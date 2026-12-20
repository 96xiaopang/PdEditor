//! Workbench 根视图：组合界面外壳、持有工作区状态、处理动作与异步文件读写、
//! 绘制主题切换的旧帧叠加层。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::Input;
use gpui_kit::component::Sizable as _;
use gpui_kit::base::input::{
    Copy as InputCopy, Cut as InputCut, Paste as InputPaste, Redo as InputRedo,
    SelectAll as InputSelectAll, Undo as InputUndo,
};
use gpui_kit::component::input::{EditorState, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::assets::IconName;
use gpui_kit::*;

use crate::document::{
    self, DocKind, LineEndings, OpenDoc, language_for_path, load_text_file,
};
use crate::auto_save;
use crate::bgtest;
use crate::command_palette::{self, Command, CommandAction};
use crate::editor::{EditorHandle, ViewMode};
use crate::markdown::model::BlockId;
use crate::export;
use crate::images;
use crate::pandoc::{self, ImportKind, PandocFormat};
use crate::session::{self, RestorePlan, SessionDoc, SnapshotEntry, WindowSession};
use crate::menus::{
    self, ExplorerMenuTarget, MenuAction, MenuDoc, MenuEntry, NativeAction, NativeMenuEntry,
    NativeMenuState,
};
use crate::prefs::{self, PrefsState, PrefsTab};
use crate::quick_open::{self, QuickOpenEntry};
use crate::search::{self, FileResult, SearchOptions, SearchOutcome};
use crate::editor::markdown_view::{
    DocStats, FormatCommand, MarkdownView, MarkdownViewEvent, ParagraphCommand,
};
use crate::state::{self, AppState};
use crate::workspace::SidePanel;
use crate::shell::activity_bar;
use crate::shell::editor_area;
use crate::shell::side_bar;
use crate::shell::status_bar::{self, ActiveDocInfo, StatusInfo};
use crate::shell::title_bar;
use crate::shell::{
    ACTIVITY_BAR_WIDTH, DIVIDER, RADIUS, RADIUS_LG, RADIUS_SM,
    SIDEBAR_DEFAULT_WIDTH, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, SIDEBAR_RESIZE_HIT_WIDTH,
    SPACE_SM, STATUS_BAR_HEIGHT, UI_FONT_SIZE, ui_family,
};
use crate::theme::{self, ThemeState, ThemeTransition, transition};
use crate::workspace::{
    ExplorerRow, FsEntry, InlineEdit, InlineEditKind, Workspace, normalize_path, read_dir_sorted,
    sort_entries,
};

actions!(
    pd_editor,
    [
        ToggleTheme,
        NewFile,
        NewWindow,
        CloseWindow,
        FocusNextWindow,
        OpenFile,
        OpenFolder,
        SaveFile,
        SaveAs,
        CloseTab,
        CloseFolder,
        Quit,
        ToggleSidebar,
        OpenSettings,
        ToggleSourceMode,
        ShowAbout,
        // 资源管理器键盘操作
        OpenEntry,
        RenameEntry,
        DeleteEntry,
        SelectPrevEntry,
        SelectNextEntry,
        // 原生菜单新增动作
        QuickOpen,
        RevealActiveInFinder,
        RenameActive,
        MoveActive,
        DeleteActive,
        CloseAllTabs,
        SaveAll,
        ExportHtml,
        ExportPdf,
        ExportImage,
        // 导入测试钩子：配合 PD_EDITOR_TEST_IMPORT_PATH 直接导入指定文件。
        ImportFromTestPath,
        Print,
        CopyAsPlainText,
        CopyAsMarkdown,
        CopyAsHtml,
        SelectParagraph,
        SelectLine,
        ShowFileTree,
        ToggleFullscreen,
        MinimizeWindow,
        ZoomWindow,
        PrevTab,
        NextTab,
        MarkdownReference,
        ClearRecentFiles,
        // 格式菜单与查找替换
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
        Find,
        FindNext,
        FindPrev,
        Replace,
        // 段落菜单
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
        // 显示菜单：大纲 / 字数统计 / 缩放 / 专注模式 / 打字机模式
        ShowOutline,
        ToggleWordCount,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ToggleFocusMode,
        ToggleTypewriterMode,
        // 命令面板（⇧⌘P）
        CommandPalette,
        // 自动保存「失焦保存」的测试钩子（PD_EDITOR_TEST_HOOKS 下 ⌃⌥⇧Q）：
        // 直接调用与窗口失焦同一个处理函数，后台模式验证用。
        TriggerBlurAutoSave,
        // 编辑菜单：跨文件搜索
        SearchInFiles
    ]
);

/// 带数据的动作：「打开最近」里每个文件一项。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct OpenRecentFileAction {
    pub path: PathBuf,
}

/// 带数据的动作：窗口菜单里每个打开文档一项。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct ActivateDocumentAction {
    pub id: u64,
}

/// 带数据的动作：「窗口」菜单里每个窗口一项（点击把该窗口带到最前）。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct FocusWindowAction {
    pub window_id: u64,
}

/// 带数据的动作：段落菜单 / ⌘0–⌘6 的标题级别（None = 段落）。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct SetHeadingAction {
    pub level: Option<u8>,
}

/// 带数据的动作：基于 pandoc 的导出格式（导出子菜单每项一项）。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct ExportPandocAction {
    pub format: PandocFormat,
}

/// 带数据的动作：自定义导出命令（custom_exports 下标）。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct CustomExportAction {
    pub index: usize,
}

/// 带数据的动作：基于 pandoc 的导入（导入子菜单每项一项）。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = pd_editor, no_json)]
pub(crate) struct ImportPandocAction {
    pub kind: ImportKind,
}

#[derive(Clone, Debug)]
pub(crate) enum CloseRequest {
    Tab(u64),
    /// 批量关闭（关闭其他标签 / 关闭右侧标签 / 全部关闭），逐个处理未保存修改。
    CloseMany(Vec<u64>),
    /// 关闭本窗口（红色关闭按钮 / ⇧⌘W）：逐个处理本窗口未保存文档后关窗；
    /// 文档 id 是本窗口的全部标签（顺序处理）。
    CloseWindow(Vec<u64>),
    /// 退出应用（⌘Q）：跨窗口逐个处理全部未保存文档，之后统一退出。
    Quit,
}

/// 会话恢复的后台读取结果（`doc_index` 对应会话文件里的 docs 下标）。
struct RestoredDocData {
    doc_index: usize,
    doc: SessionDoc,
    /// 磁盘文件内容（文件不可用时为 None）。
    disk: Option<document::LoadedText>,
    /// 快照内容（仅崩溃恢复选「恢复」的文档）。
    snapshot_text: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum AfterSave {
    None,
    CloseTab(u64),
    ContinueClose(CloseRequest),
    /// 保存全部队列：当前文档完成后继续下一个。
    SaveAllNext,
}

struct QuickOpenState {
    input: Entity<InputState>,
    query: String,
    entries: Option<Rc<Vec<QuickOpenEntry>>>,
    results: Vec<usize>,
    selected: usize,
    loading: bool,
    _subs: Vec<Subscription>,
}

/// 命令面板浮层的会话级状态（关闭即丢弃）。
struct PaletteState {
    input: Entity<InputState>,
    query: String,
    /// 打开时构建的命令列表（来自同一份菜单数据 + 内置命令）。
    commands: Rc<Vec<Command>>,
    /// 排序后的命令下标（ranked 的结果）。
    results: Vec<usize>,
    selected: usize,
    /// 结果列表的滚动句柄：↑ / ↓ 移动选中时把选中行滚到可见区域。
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FindMatch {
    /// 所见即所得：块 id、块下标与该块可见文字中的字节范围。
    Wysiwyg {
        block_id: BlockId,
        block_index: usize,
        range: std::ops::Range<usize>,
    },
    /// 源码/纯文本：编辑器全文中的字节范围。
    Source {
        range: std::ops::Range<usize>,
    },
}

struct FindState {
    open: bool,
    replace_open: bool,
    query: String,
    replacement: String,
    case_sensitive: bool,
    input: Entity<InputState>,
    replace_input: Entity<InputState>,
    matches: Vec<FindMatch>,
    current: Option<usize>,
    generation: u64,
    dirty: bool,
    scheduled: bool,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyKind {
    PlainText,
    Markdown,
    Html,
}

/// 搜索面板结果列表的扁平行：组头或匹配行。
#[derive(Clone, Debug)]
pub(crate) enum SearchRow {
    /// 文件组头：(文件下标, 匹配数)。
    Group(usize, usize),
    /// 匹配行：(文件下标, 命中下标)。
    Hit(usize, usize),
}

/// 把文件结果扁平化为组头 + 匹配行；返回首个命中行的下标。
fn build_search_rows(files: &[FileResult]) -> (Vec<SearchRow>, Option<usize>) {
    let mut rows = Vec::new();
    let mut first_hit = None;
    for (file_ix, file) in files.iter().enumerate() {
        if file.hits.is_empty() {
            continue;
        }
        rows.push(SearchRow::Group(file_ix, file.hits.len()));
        for hit_ix in 0..file.hits.len() {
            if first_hit.is_none() {
                first_hit = Some(rows.len());
            }
            rows.push(SearchRow::Hit(file_ix, hit_ix));
        }
    }
    (rows, first_hit)
}

/// 统一行高（与文件树 / 大纲一致）。
const SEARCH_ROW_HEIGHT: f32 = crate::shell::TREE_ROW_HEIGHT;

/// 跨文件搜索面板的状态（会话级；面板关闭即丢弃选择，输入内容保留）。
pub(crate) struct SearchPanelState {
    pub(crate) input: Entity<InputState>,
    /// 最近一次输入框内容（判断 Enter 是否需要重新搜索）。
    pub(crate) input_text: String,
    /// 已执行的查询（空串表示尚未搜索）。
    pub(crate) executed_query: String,
    pub(crate) options: SearchOptions,
    /// 累计的文件结果（搜索中逐批追加，完成后排序截断）。
    pub(crate) files: Vec<FileResult>,
    /// 最终结果（None = 尚未执行过搜索）。
    pub(crate) outcome: Option<Rc<SearchOutcome>>,
    /// 扁平化的结果行。
    pub(crate) rows: Rc<Vec<SearchRow>>,
    /// 选中行在 `rows` 中的下标。
    pub(crate) selected: Option<usize>,
    pub(crate) searching: bool,
    /// 正则非法等提示。
    pub(crate) error: Option<String>,
    /// 输入防抖已排程。
    scheduled: bool,
    /// 每次重新搜索递增，用于丢弃过期结果。
    generation: u64,
    /// 当次搜索的取消标志。
    cancel: Option<Rc<std::sync::atomic::AtomicBool>>,
    pub(crate) list: ListState,
    /// 上一次结果行数（变化时重置列表高度）。
    row_count: usize,
    _subs: Vec<Subscription>,
}

/// 来自搜索面板的定位目标：打开文件后把光标放到对应匹配。
#[derive(Clone, Debug)]
pub(crate) enum PendingReveal {
    /// 源码模式 / 纯文本：行号 + 行内字节偏移 + 期望文本。CRLF 归一与脏文档都按
    /// 缓冲区实际行首重算，偏移对不上时按行文本就近匹配。
    Source { line: usize, start: usize, len: usize, text: String },
    /// 所见即所得 Markdown：文件行号、行内第 N 处、匹配文本。
    Markdown { line: usize, occurrence: usize, text: String },
}

impl SearchPanelState {
    /// 用给定文件结果重建扁平行；选中恢复为首个命中行。
    fn rebuild_rows(&mut self, files: &[FileResult]) {
        let (rows, first_hit) = build_search_rows(files);
        if self.row_count != rows.len() {
            self.row_count = rows.len();
            self.list.reset_with_uniform_height(rows.len(), px(SEARCH_ROW_HEIGHT));
        }
        self.rows = Rc::new(rows);
        self.selected = first_hit;
    }

    /// 搜索完成：排序、截断并生成最终结果。
    fn finish(&mut self) {
        let outcome = Rc::new(search::finalize(std::mem::take(&mut self.files)));
        self.outcome = Some(outcome.clone());
        self.rebuild_rows(&outcome.files);
    }
}

/// 应用窗口的统一创建参数（主窗口 / ⇧⌘N 新窗口 / 会话恢复窗口共用）。
pub(crate) fn app_window_options(bounds: WindowBounds) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        // 后台测试模式：不取焦点、不上屏（AppKit 会把完全屏幕外的窗口约束回
        // 屏幕边缘留 40px 条；不上屏才能保证零可见，driver 离屏渲染照常工作）。
        focus: !bgtest::enabled(),
        show: !bgtest::enabled(),
        titlebar: Some(TitlebarOptions {
            title: Some("PdEditor".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(
                px(crate::shell::TRAFFIC_LIGHTS_X),
                px(crate::shell::TRAFFIC_LIGHTS_Y),
            )),
        }),
        app_owns_titlebar_drag: true,
        // Linux 请求客户端装饰：标题栏与窗口按钮由我们绘制；
        // 无合成器的 X11 上 gpui 会自动回退服务器装饰。其余平台忽略此字段。
        window_decorations: if cfg!(target_os = "linux") {
            Some(WindowDecorations::Client)
        } else {
            None
        },
        // 主题圆形动画约 700ms，不希望窗口未处于 key 状态时被 30fps 节流。
        inactive_frame_interval: None,
        window_min_size: Some(size(
            px(crate::shell::WINDOW_MIN_WIDTH),
            px(crate::shell::WINDOW_MIN_HEIGHT),
        )),
        app_id: Some("com.pdeditor.app".into()),
        ..Default::default()
    }
}

/// 把纯函数菜单树转成 gpui 原生菜单栏；main.rs 启动时与每次 refresh_menus 都走这里。
pub(crate) fn build_gpui_menus(state: &NativeMenuState) -> Vec<Menu> {
    let mut out = Vec::new();
    // macOS 会把第一个菜单当作应用菜单（标题显示为应用名），这里补一个真正的应用菜单，
    // 让「文件」保持为可见的第二个菜单；Windows/Linux 不需要。
    if cfg!(target_os = "macos") {
        out.push(
            Menu::new("PdEditor").items(menus::app_menu().into_iter().map(gpui_menu_entry)),
        );
    }
    out.extend(
        menus::native_menus(state)
            .into_iter()
            .map(|menu| {
                Menu::new(menu.name).items(menu.items.into_iter().map(gpui_menu_entry))
            }),
    );
    out
}

fn gpui_menu_entry(entry: NativeMenuEntry) -> MenuItem {
    match entry {
        NativeMenuEntry::Separator => MenuItem::separator(),
        NativeMenuEntry::Submenu {
            label,
            items,
            disabled,
        } => MenuItem::submenu(
            Menu::new(label)
                .items(items.into_iter().map(gpui_menu_entry))
                .disabled(disabled),
        ),
        NativeMenuEntry::Item {
            action,
            label,
            checked,
            disabled,
        } => native_action_menu_item(action, label)
            .checked(checked)
            .disabled(disabled),
    }
}

/// NativeAction → 动作实例（Box<dyn Action>）。命令面板执行命令时用
/// `window.dispatch_action` 派发同一实例，与菜单点击走同一套处理路径。
/// 与 `native_action_menu_item` 保持一一对应（os_action 六项按输入动作实例派发）。
fn boxed_native_action(action: &NativeAction) -> Box<dyn Action> {
    match action {
        NativeAction::Undo => Box::new(InputUndo),
        NativeAction::Redo => Box::new(InputRedo),
        NativeAction::Cut => Box::new(InputCut),
        NativeAction::Copy => Box::new(InputCopy),
        NativeAction::Paste => Box::new(InputPaste),
        NativeAction::SelectAll => Box::new(InputSelectAll),
        NativeAction::NewFile => Box::new(NewFile),
        NativeAction::NewWindow => Box::new(NewWindow),
        NativeAction::CloseWindow => Box::new(CloseWindow),
        NativeAction::FocusWindow(window_id) => Box::new(FocusWindowAction {
            window_id: *window_id,
        }),
        NativeAction::OpenFile => Box::new(OpenFile),
        NativeAction::OpenFolder => Box::new(OpenFolder),
        NativeAction::OpenRecentFile(path) => Box::new(OpenRecentFileAction {
            path: path.clone(),
        }),
        NativeAction::ClearRecentFiles => Box::new(ClearRecentFiles),
        NativeAction::QuickOpen => Box::new(QuickOpen),
        NativeAction::RevealInFinder => Box::new(RevealActiveInFinder),
        NativeAction::RenameActive => Box::new(RenameActive),
        NativeAction::MoveActive => Box::new(MoveActive),
        NativeAction::DeleteActive => Box::new(DeleteActive),
        NativeAction::CloseTab => Box::new(CloseTab),
        NativeAction::CloseAllTabs => Box::new(CloseAllTabs),
        NativeAction::SaveFile => Box::new(SaveFile),
        NativeAction::SaveAs => Box::new(SaveAs),
        NativeAction::SaveAll => Box::new(SaveAll),
        NativeAction::ExportHtml => Box::new(ExportHtml),
        NativeAction::ExportPdf => Box::new(ExportPdf),
        NativeAction::ExportImage => Box::new(ExportImage),
        NativeAction::ExportPandoc(format) => Box::new(ExportPandocAction {
            format: *format,
        }),
        NativeAction::CustomExport(index) => Box::new(CustomExportAction { index: *index }),
        NativeAction::ImportPandoc(kind) => Box::new(ImportPandocAction { kind: *kind }),
        NativeAction::Print => Box::new(Print),
        NativeAction::Quit => Box::new(Quit),
        NativeAction::CopyAsPlainText => Box::new(CopyAsPlainText),
        NativeAction::CopyAsMarkdown => Box::new(CopyAsMarkdown),
        NativeAction::CopyAsHtml => Box::new(CopyAsHtml),
        NativeAction::Find => Box::new(Find),
        NativeAction::FindNext => Box::new(FindNext),
        NativeAction::FindPrev => Box::new(FindPrev),
        NativeAction::Replace => Box::new(Replace),
        NativeAction::SearchInFiles => Box::new(SearchInFiles),
        NativeAction::InsertTable => Box::new(InsertTable),
        NativeAction::Bold => Box::new(Bold),
        NativeAction::Italic => Box::new(Italic),
        NativeAction::Strikethrough => Box::new(Strikethrough),
        NativeAction::Code => Box::new(Code),
        NativeAction::Highlight => Box::new(Highlight),
        NativeAction::Link => Box::new(Link),
        NativeAction::InsertImage => Box::new(InsertImage),
        NativeAction::PasteImage => Box::new(PasteImage),
        NativeAction::ClearStyles => Box::new(ClearStyles),
        NativeAction::SelectParagraph => Box::new(SelectParagraph),
        NativeAction::SelectLine => Box::new(SelectLine),
        NativeAction::SetHeading(level) => Box::new(SetHeadingAction { level: *level }),
        NativeAction::PromoteHeading => Box::new(PromoteHeading),
        NativeAction::DemoteHeading => Box::new(DemoteHeading),
        NativeAction::ToggleQuote => Box::new(ToggleQuote),
        NativeAction::ToggleBulletList => Box::new(ToggleBulletList),
        NativeAction::ToggleOrderedList => Box::new(ToggleOrderedList),
        NativeAction::ToggleTaskList => Box::new(ToggleTaskList),
        NativeAction::ToggleCodeBlock => Box::new(ToggleCodeBlock),
        NativeAction::ToggleMathBlock => Box::new(ToggleMathBlock),
        NativeAction::TaskToggle => Box::new(TaskToggle),
        NativeAction::TaskDone => Box::new(TaskDone),
        NativeAction::TaskUndone => Box::new(TaskUndone),
        NativeAction::IndentMore => Box::new(IndentMore),
        NativeAction::OutdentList => Box::new(OutdentList),
        NativeAction::InsertParagraphAbove => Box::new(InsertParagraphAbove),
        NativeAction::InsertParagraphBelow => Box::new(InsertParagraphBelow),
        NativeAction::InsertRule => Box::new(InsertRule),
        NativeAction::InsertFrontMatter => Box::new(InsertFrontMatter),
        NativeAction::ResizeTable => Box::new(ResizeTable),
        NativeAction::ToggleSourceMode => Box::new(ToggleSourceMode),
        NativeAction::CommandPalette => Box::new(CommandPalette),
        NativeAction::ToggleSidebar => Box::new(ToggleSidebar),
        NativeAction::ShowFileTree => Box::new(ShowFileTree),
        NativeAction::ShowOutline => Box::new(ShowOutline),
        NativeAction::ToggleWordCount => Box::new(ToggleWordCount),
        NativeAction::ZoomIn => Box::new(ZoomIn),
        NativeAction::ZoomOut => Box::new(ZoomOut),
        NativeAction::ZoomReset => Box::new(ZoomReset),
        NativeAction::ToggleFocusMode => Box::new(ToggleFocusMode),
        NativeAction::ToggleTypewriterMode => Box::new(ToggleTypewriterMode),
        NativeAction::ToggleFullscreen => Box::new(ToggleFullscreen),
        NativeAction::MinimizeWindow => Box::new(MinimizeWindow),
        NativeAction::ZoomWindow => Box::new(ZoomWindow),
        NativeAction::PrevTab => Box::new(PrevTab),
        NativeAction::NextTab => Box::new(NextTab),
        NativeAction::ActivateDocument(id) => Box::new(ActivateDocumentAction { id: *id }),
        NativeAction::About => Box::new(ShowAbout),
        NativeAction::MarkdownReference => Box::new(MarkdownReference),
        NativeAction::OpenSettings => Box::new(OpenSettings),
    }
}

fn native_action_menu_item(action: NativeAction, label: String) -> MenuItem {
    match action {
        NativeAction::Undo => MenuItem::os_action(label, InputUndo, OsAction::Undo),
        NativeAction::Redo => MenuItem::os_action(label, InputRedo, OsAction::Redo),
        NativeAction::Cut => MenuItem::os_action(label, InputCut, OsAction::Cut),
        NativeAction::Copy => MenuItem::os_action(label, InputCopy, OsAction::Copy),
        NativeAction::Paste => MenuItem::os_action(label, InputPaste, OsAction::Paste),
        NativeAction::SelectAll => MenuItem::os_action(label, InputSelectAll, OsAction::SelectAll),
        NativeAction::NewFile => MenuItem::action(label, NewFile),
        NativeAction::NewWindow => MenuItem::action(label, NewWindow),
        NativeAction::CloseWindow => MenuItem::action(label, CloseWindow),
        NativeAction::FocusWindow(window_id) => {
            MenuItem::action(label, FocusWindowAction { window_id })
        }
        NativeAction::OpenFile => MenuItem::action(label, OpenFile),
        NativeAction::OpenFolder => MenuItem::action(label, OpenFolder),
        NativeAction::OpenRecentFile(path) => MenuItem::action(label, OpenRecentFileAction { path }),
        NativeAction::ClearRecentFiles => MenuItem::action(label, ClearRecentFiles),
        NativeAction::QuickOpen => MenuItem::action(label, QuickOpen),
        NativeAction::RevealInFinder => MenuItem::action(label, RevealActiveInFinder),
        NativeAction::RenameActive => MenuItem::action(label, RenameActive),
        NativeAction::MoveActive => MenuItem::action(label, MoveActive),
        NativeAction::DeleteActive => MenuItem::action(label, DeleteActive),
        NativeAction::CloseTab => MenuItem::action(label, CloseTab),
        NativeAction::CloseAllTabs => MenuItem::action(label, CloseAllTabs),
        NativeAction::SaveFile => MenuItem::action(label, SaveFile),
        NativeAction::SaveAs => MenuItem::action(label, SaveAs),
        NativeAction::SaveAll => MenuItem::action(label, SaveAll),
        NativeAction::ExportHtml => MenuItem::action(label, ExportHtml),
        NativeAction::ExportPdf => MenuItem::action(label, ExportPdf),
        NativeAction::ExportImage => MenuItem::action(label, ExportImage),
        NativeAction::ExportPandoc(format) => {
            MenuItem::action(label, ExportPandocAction { format })
        }
        NativeAction::CustomExport(index) => MenuItem::action(label, CustomExportAction { index }),
        NativeAction::ImportPandoc(kind) => MenuItem::action(label, ImportPandocAction { kind }),
        NativeAction::Print => MenuItem::action(label, Print),
        NativeAction::Quit => MenuItem::action(label, Quit),
        NativeAction::CopyAsPlainText => MenuItem::action(label, CopyAsPlainText),
        NativeAction::CopyAsMarkdown => MenuItem::action(label, CopyAsMarkdown),
        NativeAction::CopyAsHtml => MenuItem::action(label, CopyAsHtml),
        NativeAction::Find => MenuItem::action(label, Find),
        NativeAction::FindNext => MenuItem::action(label, FindNext),
        NativeAction::FindPrev => MenuItem::action(label, FindPrev),
        NativeAction::Replace => MenuItem::action(label, Replace),
        NativeAction::SearchInFiles => MenuItem::action(label, SearchInFiles),
        NativeAction::InsertTable => MenuItem::action(label, InsertTable),
        NativeAction::Bold => MenuItem::action(label, Bold),
        NativeAction::Italic => MenuItem::action(label, Italic),
        NativeAction::Strikethrough => MenuItem::action(label, Strikethrough),
        NativeAction::Code => MenuItem::action(label, Code),
        NativeAction::Highlight => MenuItem::action(label, Highlight),
        NativeAction::Link => MenuItem::action(label, Link),
        NativeAction::InsertImage => MenuItem::action(label, InsertImage),
        NativeAction::PasteImage => MenuItem::action(label, PasteImage),
        NativeAction::ClearStyles => MenuItem::action(label, ClearStyles),
        NativeAction::SelectParagraph => MenuItem::action(label, SelectParagraph),
        NativeAction::SelectLine => MenuItem::action(label, SelectLine),
        NativeAction::SetHeading(level) => MenuItem::action(label, SetHeadingAction { level }),
        NativeAction::PromoteHeading => MenuItem::action(label, PromoteHeading),
        NativeAction::DemoteHeading => MenuItem::action(label, DemoteHeading),
        NativeAction::ToggleQuote => MenuItem::action(label, ToggleQuote),
        NativeAction::ToggleBulletList => MenuItem::action(label, ToggleBulletList),
        NativeAction::ToggleOrderedList => MenuItem::action(label, ToggleOrderedList),
        NativeAction::ToggleTaskList => MenuItem::action(label, ToggleTaskList),
        NativeAction::ToggleCodeBlock => MenuItem::action(label, ToggleCodeBlock),
        NativeAction::ToggleMathBlock => MenuItem::action(label, ToggleMathBlock),
        NativeAction::TaskToggle => MenuItem::action(label, TaskToggle),
        NativeAction::TaskDone => MenuItem::action(label, TaskDone),
        NativeAction::TaskUndone => MenuItem::action(label, TaskUndone),
        NativeAction::IndentMore => MenuItem::action(label, IndentMore),
        NativeAction::OutdentList => MenuItem::action(label, OutdentList),
        NativeAction::InsertParagraphAbove => MenuItem::action(label, InsertParagraphAbove),
        NativeAction::InsertParagraphBelow => MenuItem::action(label, InsertParagraphBelow),
        NativeAction::InsertRule => MenuItem::action(label, InsertRule),
        NativeAction::InsertFrontMatter => MenuItem::action(label, InsertFrontMatter),
        NativeAction::ResizeTable => MenuItem::action(label, ResizeTable),
        NativeAction::ToggleSourceMode => MenuItem::action(label, ToggleSourceMode),
        NativeAction::CommandPalette => MenuItem::action(label, CommandPalette),
        NativeAction::ToggleSidebar => MenuItem::action(label, ToggleSidebar),
        NativeAction::ShowFileTree => MenuItem::action(label, ShowFileTree),
        NativeAction::ShowOutline => MenuItem::action(label, ShowOutline),
        NativeAction::ToggleWordCount => MenuItem::action(label, ToggleWordCount),
        NativeAction::ZoomIn => MenuItem::action(label, ZoomIn),
        NativeAction::ZoomOut => MenuItem::action(label, ZoomOut),
        NativeAction::ZoomReset => MenuItem::action(label, ZoomReset),
        NativeAction::ToggleFocusMode => MenuItem::action(label, ToggleFocusMode),
        NativeAction::ToggleTypewriterMode => MenuItem::action(label, ToggleTypewriterMode),
        NativeAction::ToggleFullscreen => MenuItem::action(label, ToggleFullscreen),
        NativeAction::MinimizeWindow => MenuItem::action(label, MinimizeWindow),
        NativeAction::ZoomWindow => MenuItem::action(label, ZoomWindow),
        NativeAction::PrevTab => MenuItem::action(label, PrevTab),
        NativeAction::NextTab => MenuItem::action(label, NextTab),
        NativeAction::ActivateDocument(id) => {
            MenuItem::action(label, ActivateDocumentAction { id })
        }
        NativeAction::About => MenuItem::action(label, ShowAbout),
        NativeAction::MarkdownReference => MenuItem::action(label, MarkdownReference),
        NativeAction::OpenSettings => MenuItem::action(label, OpenSettings),
    }
}

/// 行内命名后台操作结果。
enum EditOutcome {
    Success {
        new_path: PathBuf,
        dir: PathBuf,
        kind: InlineEditKind,
        old_path: Option<PathBuf>,
    },
    Occupied(String),
    Failed(String),
}

pub struct Workbench {
    focus_handle: FocusHandle,
    /// 本窗口句柄（会话写入 / 窗口菜单 / 退出流程的跨窗口协调用）。
    window_handle: AnyWindowHandle,
    /// 资源管理器键盘焦点（F2 / ⌘⌫ / Enter / ↑↓）。
    explorer_focus: FocusHandle,
    explorer_edit_id: u64,
    /// 行内输入框是否已经取得过焦点；用于在渲染时检测失焦并确认。
    explorer_edit_focused: bool,
    /// 主题切换按钮在窗口中的位置，作为圆形动画的圆心来源。
    theme_button_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 上一动画帧的 render 时间，用于日志里统计帧间隔。
    last_frame_at: Rc<Cell<Option<Instant>>>,
    pub(crate) workspace: Workspace,
    /// 每个文档的编辑事件订阅 / state 观察；关闭标签时一并丢弃。
    subscriptions: HashMap<u64, Vec<Subscription>>,
    pending_opens: HashSet<PathBuf>,
    cursor_cache: Option<(u64, usize, usize)>,
    /// 侧边栏拖拽起点：(按下时的鼠标 x，按下时的侧边栏宽度)。
    sidebar_drag: Option<(f32, f32)>,
    pub(crate) tab_scroll: ScrollHandle,
    /// 标签栏「全部标签」下拉列表是否展开。
    pub(crate) tabs_dropdown: bool,
    last_window_bounds: Option<WindowBounds>,
    /// 监听工作区根目录的文件变化（P1）。
    watcher: Option<RecommendedWatcher>,
    /// 最近一次构建/渲染时的原生菜单状态，用于只在状态变化时重建菜单。
    /// 仅当本窗口是焦点窗口时才真正 set_menus（菜单栏跟随焦点窗口）。
    last_menu_state: Option<NativeMenuState>,
    /// 上一次写入的原生窗口标题（变化时才调 set_window_title）。
    last_window_title: Option<String>,
    /// 快速打开浮层与后台索引缓存。
    quick_open: Option<QuickOpenState>,
    quick_open_index: Rc<RefCell<Option<Rc<Vec<QuickOpenEntry>>>>>,
    quick_open_scanning: bool,
    quick_open_generation: u64,
    _quick_open_interceptor: Option<Subscription>,
    /// 命令面板浮层（⇧⌘P）；None = 关闭。
    palette: Option<PaletteState>,
    /// 命令面板按键拦截器（浮层打开时接管全部按键，先于快速打开注册）。
    _palette_interceptor: Option<Subscription>,
    /// 保存全部：逐个保存/另存为的剩余文档 id 队列。
    save_all_queue: Vec<u64>,
    /// 菜单「重新命名…」等待资源管理器行出现后进入树内编辑。
    pending_explorer_rename: Option<PathBuf>,
    /// 对话框重命名：目标路径 + 输入框实体。
    rename_dialog: Option<(PathBuf, Entity<InputState>)>,
    _rename_dialog_sub: Option<Subscription>,
    /// 查找/替换浮层状态。
    find: Option<FindState>,
    _find_interceptor: Option<Subscription>,
    /// 跨文件搜索面板状态（首次 ⇧⌘F / 点击活动栏时创建）。
    pub(crate) search: Option<SearchPanelState>,
    _search_interceptor: Option<Subscription>,
    /// 搜索面板「打开并定位」的待执行目标。
    pending_reveal: Option<(PathBuf, PendingReveal)>,
    /// 专注模式 / 打字机模式（窗口内会话级开关，不持久化）。
    focus_mode: bool,
    typewriter_mode: bool,
    /// 字数统计面板是否打开。
    word_count_panel: bool,
    /// 大纲面板虚拟列表状态。
    outline_scroll: ListState,
    /// 上一次大纲"当前项"下标（变化时自动滚动到可见）。
    outline_current_index: Option<usize>,
    /// 大纲面板上一次渲染的标题数（数量变化时重置列表高度）。
    outline_count: usize,
    /// 崩溃快照：每个文档上次写入快照的内容哈希（变更检测；doc id 窗口内唯一）。
    snapshot_hashes: HashMap<u64, u64>,
    /// 启动时计算好的会话恢复计划（Root 挂载后延后执行；仅启动主窗口持有）。
    pending_restore: Option<RestorePlan>,
    /// 多窗口恢复：打开其余窗口之后要装入的窗口会话片段（含本窗口）。
    /// 弹崩溃恢复对话框期间先暂存，点「恢复 / 忽略」后统一执行。
    restore_pieces: Option<Vec<(AnyWindowHandle, WindowSession)>>,
    /// 应用会话恢复期间暂时抑制「写会话 / 写快照」。
    pub(crate) restoring: bool,
    /// PDF 导出进行中（进行中时忽略再次触发）。
    pdf_busy: bool,
    /// ⌘P 打印进行中（面板开着也算；进行中时忽略再次触发）。
    print_busy: bool,
    /// 导出图片进行中（进行中时忽略再次触发）。
    export_image_busy: bool,
    /// pandoc 导出 / 自定义导出命令进行中（进行中时忽略再次触发）。
    pandoc_busy: bool,
    /// 偏好设置浮层（⌘,）；None = 关闭。
    prefs: Option<PrefsState>,
    /// 偏好设置按键拦截器（浮层打开时接管全部按键，必须最先注册）。
    _prefs_interceptor: Option<Subscription>,
    /// 后台测试模式剪贴板拦截器：⌘C/⌘X/⌘V 全走隔离文件，不碰系统剪贴板。
    /// 必须最先注册（先于偏好设置拦截器）；非后台模式注册的空拦截器。
    _bg_clip_interceptor: Option<Subscription>,
    /// 非 mac 的应用内菜单栏（AppMenuBar 渲染在标题栏里）；macOS 用原生菜单栏，
    /// 该字段不编译。
    #[cfg(not(target_os = "macos"))]
    menu_bar: Option<Entity<AppMenuBar>>,
    /// 自动保存：每个文档最后一次修改的时间（延迟触发的判定基准）。
    last_doc_edit: HashMap<u64, Instant>,
    /// 自动保存延迟定时器是否已排程（本窗口共用一个）。
    auto_save_scheduled: bool,
    /// 自动保存因只读 / 文件消失被跳过后已提示过的文档（每文档只提示一次）。
    auto_save_warned: HashSet<u64>,
    /// 「启动时显示侧边栏」的覆盖值：偏好设置开关写入（只影响下次启动，
    /// 不改变当前窗口）；其余路径（⇧⌘L、面板切换、程序化打开）保持既有行为，
    /// 设置跟随当前侧边栏状态。
    sidebar_visible_override: Option<bool>,
}

impl Workbench {
    /// 启动时的主窗口：负责会话恢复编排与命令行路径（多窗口恢复也由它驱动）。
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        cli_path: Option<PathBuf>,
    ) -> Self {
        let mut this = Self::build(window, cx);
        this.startup_session_restore(window, cx, cli_path);
        this
    }

    /// 附加窗口（⇧⌘N 新建窗口 / 多窗口恢复时创建）：无会话恢复、无命令行路径。
    /// 初始内容（继承文件夹 + 新建未命名文档）由打开方在窗口就绪后设置。
    pub(crate) fn new_extra(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(window, cx)
    }

    fn build(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        state::register_window(window.window_handle(), cx.entity(), cx);

        let this_weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this_weak
                .update(cx, |this, cx| this.handle_window_should_close(window, cx))
                .unwrap_or(true)
        });

        // 后台测试模式剪贴板拦截器最先注册：⌘C/⌘X/⌘V 一律不落到系统剪贴板。
        // 编辑器聚焦时走隔离文件；其余上下文（查找框等）直接吞掉。
        let bg_clip_weak = cx.entity().downgrade();
        let bg_clip_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            if !bgtest::enabled() {
                return;
            }
            let Some(this) = bg_clip_weak.upgrade() else {
                return;
            };
            let handled = this.update(cx, |this, cx| this.handle_bg_clip_key(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });
        let prefs_weak = cx.entity().downgrade();
        // 偏好设置拦截器最先注册：浮层打开时先于快速打开 / 查找 / 搜索 / 编辑器拦截器，
        // 由它决定放行（偏好设置输入框）或吞掉（其余按键，避免落到文档与工作区动作）。
        let prefs_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = prefs_weak.upgrade() else {
                return;
            };
            let handled = this.update(cx, |this, cx| this.handle_prefs_key(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });
        let palette_weak = cx.entity().downgrade();
        // 命令面板拦截器紧跟偏好设置之后注册（先于快速打开 / 查找 / 搜索 / 编辑器）：
        // 面板打开时由它仲裁按键——放行输入框编辑按键，其余一律吞掉，
        // 保证面板打开期间文档不被其它按键改动。
        let palette_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = palette_weak.upgrade() else {
                return;
            };
            let handled = this.update(cx, |this, cx| this.handle_palette_key(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });
        let quick_open_weak = cx.entity().downgrade();
        let quick_open_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = quick_open_weak.upgrade() else {
                return;
            };
            let handled = this.update(cx, |this, cx| this.handle_quick_open_key(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });
        let find_weak = cx.entity().downgrade();
        let find_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = find_weak.upgrade() else {
                return;
            };
            let handled = this.update(cx, |this, cx| this.handle_find_key(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });
        let search_weak = cx.entity().downgrade();
        let search_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = search_weak.upgrade() else {
                return;
            };
            let handled = this.update(cx, |this, cx| this.handle_search_key(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });

        let mut this = Self {
            focus_handle,
            window_handle: window.window_handle(),
            explorer_focus: cx.focus_handle(),
            explorer_edit_id: 0,
            explorer_edit_focused: false,
            theme_button_bounds: Rc::new(Cell::new(None)),
            last_frame_at: Rc::new(Cell::new(None)),
            workspace: Workspace::new(
                cx.global::<AppState>().settings.sidebar_width,
                cx.global::<AppState>().settings.sidebar_visible,
                cx.global::<AppState>().settings.sidebar_panel,
            ),
            subscriptions: HashMap::new(),
            pending_opens: HashSet::new(),
            cursor_cache: None,
            sidebar_drag: None,
            tab_scroll: ScrollHandle::new(),
            tabs_dropdown: false,
            last_window_bounds: Some(window.window_bounds()),
            watcher: None,
            last_menu_state: None,
            last_window_title: None,
            quick_open: None,
            quick_open_index: Rc::new(RefCell::new(None)),
            quick_open_scanning: false,
            quick_open_generation: 0,
            _quick_open_interceptor: Some(quick_open_interceptor),
            palette: None,
            _palette_interceptor: Some(palette_interceptor),
            save_all_queue: Vec::new(),
            pending_explorer_rename: None,
            rename_dialog: None,
            _rename_dialog_sub: None,
            find: None,
            _find_interceptor: Some(find_interceptor),
            search: None,
            _search_interceptor: Some(search_interceptor),
            pending_reveal: None,
            focus_mode: false,
            typewriter_mode: false,
            word_count_panel: false,
            outline_scroll: ListState::new(0, ListAlignment::Top, px(200.0))
                .with_uniform_item_height(px(crate::shell::TREE_ROW_HEIGHT)),
            outline_current_index: None,
            outline_count: 0,
            snapshot_hashes: HashMap::new(),
            pending_restore: None,
            restore_pieces: None,
            restoring: false,
            pdf_busy: false,
            print_busy: false,
            export_image_busy: false,
            pandoc_busy: false,
            prefs: None,
            _prefs_interceptor: Some(prefs_interceptor),
            _bg_clip_interceptor: Some(bg_clip_interceptor),
            sidebar_visible_override: None,
            #[cfg(not(target_os = "macos"))]
            menu_bar: None,
            last_doc_edit: HashMap::new(),
            auto_save_scheduled: false,
            auto_save_warned: HashSet::new(),
        };

        cx.observe_window_bounds(window, |this, window, _cx| {
            this.last_window_bounds = Some(window.window_bounds());
        })
        .detach();
        // 窗口失焦 / 隐藏时立刻把有改动的文档写入崩溃快照；开启「失焦时自动保存」
        // 时顺带保存本窗口有路径的未保存文档（沿用同一个失焦钩子）。
        // 获得焦点时接管菜单栏（原生菜单栏是应用级的，始终对应焦点窗口的状态）。
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh_menus(window, cx);
            } else {
                this.write_snapshots_now(cx);
                this.auto_save_on_window_deactivated(window, cx);
            }
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.persist_settings_snapshot(cx);
            async {}
        })
        .detach();

        this.refresh_menus(window, cx);

        // 后台探测 pandoc（导入 / pandoc 导出 / 偏好设置导出页都要用）；结果在应用级
        // 缓存（全部窗口共用），探测未完成时导出路径会同步兜底再探一次。
        // 只有还没有探测过的窗口才发起探测（多窗口下避免重复探测）。
        if !cx.global::<AppState>().pandoc_checked {
            cx.global_mut::<AppState>().pandoc_checked = true;
            let weak = cx.entity().downgrade();
            cx.spawn_in(window, async move |_, cx| {
                let info = cx
                    .background_spawn(async move { pandoc::detect() })
                    .await;
                let _ = weak.update(cx, |_this, cx| {
                    let global = cx.global_mut::<AppState>();
                    global.pandoc_info = info;
                    global.pandoc_checked = true;
                    cx.notify();
                });
            })
            .detach();
        }

        this
    }

    /// 主窗口的会话初始化：读上次会话 → 立刻写 clean:false（此后崩溃可识别）→
    /// 计算恢复计划（Root 挂载后延后执行）。带路径参数启动不恢复会话
    /// （restore_session 关闭也不恢复）。
    fn startup_session_restore(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        cli_path: Option<PathBuf>,
    ) {
        if let Some(base) = crate::settings::data_dir() {
            let previous = session::load_session(&base);
            session::mark_unclean(&base, previous.as_ref());
            // 快照索引是应用级共享状态：启动时读入（内存态权威）。
            cx.global_mut::<AppState>().snapshot_index = session::load_index(&base);
            // 启动时清理 7 天前的快照文件（只删过期文件，索引随后在主线程修剪）。
            let cleanup_base = base.clone();
            cx.background_spawn(async move {
                session::cleanup_expired(&cleanup_base);
            })
            .detach();
            let restore_enabled = cx.global::<AppState>().settings.restore_session;
            let plan = if cli_path.is_some() || !restore_enabled {
                RestorePlan::None
            } else {
                session::plan_restore(
                    &base,
                    previous.as_ref(),
                    &cx.global::<AppState>().snapshot_index,
                )
            };
            if !matches!(plan, RestorePlan::None) {
                self.pending_restore = Some(plan);
                // 延后到 Root 挂载完成之后再恢复：对话框 / 通知依赖 Root 的窗口状态。
                let this_handle = cx.entity();
                window.defer(cx, move |window, cx| {
                    let _ = this_handle.update(cx, |this, cx| {
                        this.apply_pending_restore(window, cx);
                    });
                });
            }
        }

        if let Some(path) = cli_path {
            // 延后到 Root 挂载完成之后再处理命令行路径：通知/对话框依赖 Root 的窗口状态，
            // 在视图构造函数里直接调用会拿不到 WindowState。
            let this_handle = cx.entity();
            window.defer(cx, move |window, cx| {
                let _ = this_handle.update(cx, |this, cx| {
                    this.open_initial_path(path, window, cx);
                });
            });
        }
    }

    // ---- 主题 ----

    pub(crate) fn theme_toggle_origin(&self, window: &Window) -> Point<Pixels> {
        if let Some(bounds) = self.theme_button_bounds.get() {
            bounds.center()
        } else {
            // 还没渲染过按钮时退回到窗口左下角。
            let viewport = window.viewport_size();
            point(px(0.), viewport.height)
        }
    }

    pub(crate) fn on_toggle_theme(&mut self, _: &ToggleTheme, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.theme_toggle_origin(window);
        log::debug!(
            "toggle theme via action (keyboard/menu), origin=({:.1},{:.1})",
            origin.x.as_f32(),
            origin.y.as_f32()
        );
        theme::toggle_theme(window, cx, origin);
        self.persist_settings(window, cx);
        cx.notify();
    }

    // ---- 原生菜单栏 ----

    /// 汇总当前菜单相关状态；纯数据，交给 menus::native_menus 构建条目树。
    /// 「窗口」菜单的窗口列表从全局窗口注册表逐个读取（跳过本窗口——它正在被更新）。
    fn menu_state(&mut self, window: &Window, cx: &mut Context<Self>) -> NativeMenuState {
        let active = self.workspace.active_doc();
        let docs = self
            .workspace
            .docs
            .iter()
            .map(|doc| MenuDoc {
                id: doc.id,
                title: doc.title(),
            })
            .collect();
        let editor_focused = active.is_some_and(|doc| doc.editor.is_editor_focused(window, cx));
        let format = active
            .filter(|doc| doc.editor.view_mode() == Some(ViewMode::Wysiwyg))
            .map(|doc| doc.editor.format_status(cx))
            .unwrap_or_default();
        // 段落菜单状态：非所见即所得（源码模式 / 纯文本）默认全置灰。
        let paragraph = active
            .map(|doc| doc.editor.paragraph_status(cx))
            .unwrap_or_default();
        // 「窗口」菜单数据：全部窗口的 `<活动文档名> — <文件夹名或 PdEditor>` 与焦点态。
        // 本窗口（正在被更新，不能重入）直接取自己的状态，其余窗口从注册表读取。
        let self_handle = self.window_handle;
        let self_title = self.workspace.active_doc().map(|doc| doc.title());
        let self_folder = self
            .workspace
            .root
            .as_deref()
            .and_then(|root| root.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let self_label =
            menus::window_menu_label(self_title.as_deref(), self_folder.as_deref());
        let mut others: Vec<(u64, String, bool)> = state::live_windows(cx)
            .into_iter()
            .filter(|entry| entry.handle != self_handle)
            .filter_map(|entry| state::read_window_menu_entry(entry.handle, cx))
            .collect();
        others.insert(
            0,
            (self_handle.window_id().as_u64(), self_label, true),
        );
        let windows = others
            .into_iter()
            .take(state::WINDOW_LIST_LIMIT)
            .map(|(id, title, focused)| crate::menus::MenuWindow { id, title, focused })
            .collect();
        let (recent_files, custom_exports) = {
            let global = cx.global::<AppState>();
            (
                global.settings.recent_files.clone(),
                global
                    .settings
                    .custom_exports
                    .iter()
                    .map(|entry| entry.name.clone())
                    .collect(),
            )
        };
        NativeMenuState {
            has_active_block: paragraph.has_active_block,
            heading_level: paragraph.heading_level,
            is_plain_paragraph: paragraph.is_plain_paragraph,
            is_quote: paragraph.is_quote,
            is_ordered_list: paragraph.is_ordered_list,
            is_unordered_list: paragraph.is_unordered_list,
            is_task_list: paragraph.is_task_list,
            is_code_block: paragraph.is_code_block,
            can_task_state: paragraph.can_task_state,
            can_indent: paragraph.can_indent,
            can_heading_ops: paragraph.can_heading_ops,
            can_list_ops: paragraph.can_list_ops,
            can_quote_ops: paragraph.can_quote_ops,
            can_code_ops: paragraph.can_code_ops,
            can_math_ops: paragraph.can_math_ops,
            in_table: paragraph.in_table,
            is_math_block: paragraph.is_math_block,
            sidebar_panel_is_outline: self.workspace.sidebar_panel == SidePanel::Outline,
            word_count_open: self.word_count_panel,
            focus_mode: self.focus_mode,
            typewriter_mode: self.typewriter_mode,

            has_active_doc: active.is_some(),
            active_path: active.and_then(|doc| doc.path.clone()),
            trash_disabled: bgtest::menu_delete_disabled(),
            active_is_markdown: active.is_some_and(|doc| doc.kind == DocKind::Markdown),
            is_source_mode: active
                .is_some_and(|doc| doc.editor.view_mode() == Some(ViewMode::Source)),
            is_wysiwyg: active.is_some_and(|doc| {
                doc.kind == DocKind::Markdown && doc.editor.view_mode() == Some(ViewMode::Wysiwyg)
            }),
            sidebar_visible: self.workspace.sidebar_visible,
            fullscreen: window.is_fullscreen(),
            editor_focused,
            can_format: active.is_some() && editor_focused,
            can_insert_table: active.is_some_and(|doc| doc.kind == DocKind::Markdown)
                && active.is_some_and(|doc| doc.editor.view_mode() == Some(ViewMode::Wysiwyg)),
            format_bold: format.bold,
            format_italic: format.italic,
            format_strike: format.strike,
            format_code: format.code,
            format_highlight: format.highlight,
            format_link: format.link,
            docs,
            active_doc: self.workspace.active,
            recent_files,
            custom_exports,
            windows,
        }
    }

    /// 集中重建原生菜单；状态变化后调用（render 也会比较状态并在变化时延后调用）。
    /// 菜单栏跟随焦点窗口：只有本窗口是焦点窗口时才真正重建；后台窗口只更新
    /// 本地缓存（它获得焦点时会由激活观察器重建菜单）。
    pub(crate) fn refresh_menus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let menu_state = self.menu_state(window, cx);
        let changed = self.last_menu_state.as_ref() != Some(&menu_state);
        self.last_menu_state = Some(menu_state.clone());
        // 菜单栏跟随焦点窗口。应用失去焦点时 macOS 仍保留应用内的 key 窗口，
        // 此时后台窗口不得抢菜单；没有任何 key 窗口（应用刚启动 / 自动化环境）
        // 时允许刷新，行为与单窗口时代一致。
        let may_rebuild =
            window.is_window_active() || cx.active_window().is_none();
        if may_rebuild {
            log::debug!(
                "refresh menus from window {} (docs={}, windows={})",
                window.window_handle().window_id().as_u64(),
                menu_state.docs.len(),
                menu_state.windows.len()
            );
            cx.set_menus(build_gpui_menus(&menu_state));
            // 非 mac 的平台后端只把菜单存进内存、不渲染：同一份菜单数据同步给
            // gpui-base 的 GlobalState，标题栏里的 AppMenuBar 从这里读取并重建。
            #[cfg(not(target_os = "macos"))]
            {
                use gpui_kit::component::GlobalState as ComponentGlobalState;
                let owned: Vec<gpui_kit::OwnedMenu> = build_gpui_menus(&menu_state)
                    .into_iter()
                    .map(|menu| menu.owned())
                    .collect();
                ComponentGlobalState::global_mut(cx).set_app_menus(owned);
                if let Some(menu_bar) = &self.menu_bar {
                    menu_bar.update(cx, |bar, cx| bar.reload(cx));
                }
            }
        } else if changed {
            log::debug!(
                "skip menu rebuild for background window {}",
                window.window_handle().window_id().as_u64()
            );
        }
    }

    /// 记录最近打开的文件并持久化（最新在前、去重、上限 20；应用级共享）。
    fn record_recent_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        {
            let global = cx.global_mut::<AppState>();
            if global.settings.recent_files.first().map(PathBuf::as_path) == Some(path) {
                return;
            }
            global.settings.record_recent_file(&path.to_path_buf());
        }
        self.persist_settings_snapshot(cx);
    }

    // ---- 设置持久化 ----

    pub(crate) fn persist_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.last_window_bounds = Some(window.window_bounds());
        self.persist_settings_snapshot(cx);
    }

    /// 把设置写入磁盘：全局字段取共享设置，窗口相关字段（侧边栏状态与窗口矩形）
    /// 来自本窗口。多窗口下哪个窗口最后持久化，启动侧边栏就跟随哪个窗口。
    pub(crate) fn persist_settings_snapshot(&mut self, cx: &mut Context<Self>) {
        let bounds = self.last_window_bounds;
        let theme = cx.global::<ThemeState>().mode.as_settings_str().to_string();
        let global = cx.global_mut::<AppState>();
        let settings = &mut global.settings;
        settings.sidebar_width = self.workspace.sidebar_width;
        // 偏好设置开关的覆盖值优先；否则跟随当前侧边栏状态（既有行为）。
        settings.sidebar_visible = self
            .sidebar_visible_override
            .unwrap_or(self.workspace.sidebar_visible);
        settings.sidebar_panel = self.workspace.sidebar_panel;
        settings.editor_zoom = crate::shell::editor_zoom();
        settings.theme = theme;
        // 后台测试模式：窗口位置不写入设置（屏幕外坐标绝不落盘）。
        if let Some(bounds) = bounds
            && let Some(rect) = bgtest::persisted_window_rect(bounds)
        {
            settings.window = Some(rect);
        }
        crate::settings::save(settings);
    }

    // ---- 会话与崩溃快照 ----

    /// 快照与会话文件的落盘目录；测试隔离由 PD_EDITOR_SETTINGS_DIR 保证。
    fn session_base() -> Option<PathBuf> {
        crate::settings::data_dir()
    }

    /// 本窗口的会话文档列表（纯数据，供应用级会话写入汇总）。
    pub(crate) fn session_docs(&self, cx: &App) -> Vec<SessionDoc> {
        self.workspace
            .docs
            .iter()
            .map(|doc| SessionDoc {
                path: doc.path.clone(),
                untitled_name: doc.untitled_name.clone(),
                kind: match doc.kind {
                    DocKind::Markdown => "markdown".to_string(),
                    DocKind::PlainText => "plain".to_string(),
                },
                view_mode: doc.editor.view_mode().map(|mode| match mode {
                    ViewMode::Wysiwyg => "wysiwyg".to_string(),
                    ViewMode::Source => "source".to_string(),
                }),
                cursor: Some(doc.editor.cursor_position(cx)),
            })
            .collect()
    }

    /// 活动标签在文档列表中的下标。
    pub(crate) fn session_active_index(&self) -> Option<usize> {
        self.workspace.active_index()
    }

    /// 侧边栏面板的会话名称。
    pub(crate) fn session_panel_name(&self) -> &'static str {
        match self.workspace.sidebar_panel {
            SidePanel::Files => "files",
            SidePanel::Outline => "outline",
            SidePanel::Search => "search",
        }
    }

    /// 标签集合 / 活动标签 / 侧边栏变化后更新会话（clean: false）。
    /// 会话由应用级统一写（汇总全部窗口）；defer 到当前更新栈之外，避免
    /// 写会话时重入本窗口的实体借用。
    fn update_session(&mut self, cx: &mut Context<Self>) {
        if self.restoring {
            return;
        }
        cx.defer(|cx| state::write_session_all(cx, None, false));
    }

    /// 文档内容变化后调用：排程 20 秒定时快照（全局一个，覆盖全部窗口）。
    fn schedule_snapshot(&mut self, cx: &mut Context<Self>) {
        {
            let global = cx.global_mut::<AppState>();
            if global.snapshot_scheduled || self.restoring || !self.workspace.has_dirty_docs() {
                return;
            }
            global.snapshot_scheduled = true;
        }
        cx.spawn(async move |_this, cx| {
            cx.background_executor().timer(session::SNAPSHOT_INTERVAL).await;
            let _ = cx.update(|cx| {
                cx.global_mut::<AppState>().snapshot_scheduled = false;
                // 全局定时器到点：逐个窗口写入自己的未保存文档快照。
                for entry in state::live_windows(cx) {
                    state::update_workbench(entry.handle, cx, |this, _window, cx| {
                        this.write_snapshots_now(cx);
                    });
                }
            });
        })
        .detach();
    }

    /// 立刻写入本窗口有改动的文档快照（20 秒全局定时与窗口失焦共用）。
    fn write_snapshots_now(&mut self, cx: &mut Context<Self>) {
        if self.restoring {
            return;
        }
        let Some(base) = Self::session_base() else {
            return;
        };
        let mut batch: Vec<(String, String, SnapshotEntry)> = Vec::new();
        let mut removals: Vec<String> = Vec::new();
        for doc in &self.workspace.docs {
            let text = doc.editor.text(cx);
            if !doc.dirty {
                // 干净文档不应留有快照。
                let key = session::doc_key(doc.path.as_deref(), doc.untitled_name.as_deref());
                removals.push(key);
                continue;
            }
            // 未命名但空内容的文档不值得快照。
            if doc.path.is_none() && text.trim().is_empty() {
                continue;
            }
            let hash = session::fnv1a(text.as_bytes());
            let key = session::doc_key(doc.path.as_deref(), doc.untitled_name.as_deref());
            if self.snapshot_hashes.get(&doc.id) == Some(&hash) {
                continue;
            }
            self.snapshot_hashes.insert(doc.id, hash);
            let saved_hash = session::fnv1a(doc.saved_text.as_bytes());
            let entry = SnapshotEntry {
                key: key.clone(),
                path: doc.path.clone(),
                untitled: doc.path.is_none(),
                untitled_name: doc.untitled_name.clone(),
                updated_at: session::now_ms(),
                saved_hash,
                text_hash: hash,
            };
            batch.push((key, text, entry));
        }
        // 快照索引是应用级共享状态：本窗口负责自己文档的条目增删。
        let mut removed_keys: Vec<String> = Vec::new();
        {
            let global = cx.global_mut::<AppState>();
            let index = &mut global.snapshot_index;
            for key in &removals {
                if index.entry_mut(key).is_some() {
                    index.remove(key);
                    removed_keys.push(key.clone());
                }
            }
        }
        if !removed_keys.is_empty() {
            let delete_base = base.clone();
            cx.background_spawn(async move {
                for key in removed_keys {
                    session::delete_snapshot(&delete_base, &key);
                }
            })
            .detach();
        }
        if batch.is_empty() {
            return;
        }
        let write_base = base.clone();
        let write_batch = batch.clone();
        cx.background_spawn(async move {
            for (key, text, _) in &write_batch {
                if let Err(err) = session::save_snapshot(&write_base, key, text) {
                    log::warn!("failed to write snapshot {key}: {err}");
                }
            }
        })
        .detach();
        let global = cx.global_mut::<AppState>();
        let index = &mut global.snapshot_index;
        for (_, _, entry) in batch {
            index.remove(&entry.key);
            index.entries.push(entry);
        }
        session::write_index(&base, index);
    }

    /// 按文档标识删除崩溃快照（保存成功 / 「不保存」关闭后）。
    fn remove_snapshot_by_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(base) = Self::session_base() else {
            return;
        };
        {
            let global = cx.global_mut::<AppState>();
            if global.snapshot_index.entry_mut(key).is_none() {
                return;
            }
            global.snapshot_index.remove(key);
            session::write_index(&base, &global.snapshot_index);
        }
        let key = key.to_string();
        cx.background_spawn(async move {
            session::delete_snapshot(&base, &key);
        })
        .detach();
    }

    /// 删除一个文档当前标识对应的崩溃快照。
    fn delete_doc_snapshot(&mut self, doc_id: u64, cx: &mut Context<Self>) {
        let Some(key) = self
            .workspace
            .doc(doc_id)
            .map(|doc| session::doc_key(doc.path.as_deref(), doc.untitled_name.as_deref()))
        else {
            return;
        };
        self.remove_snapshot_by_key(&key, cx);
    }

    /// 执行启动时算好的恢复计划（Root 已挂载）。
    fn apply_pending_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.pending_restore.take() else {
            return;
        };
        match plan {
            RestorePlan::None => {}
            RestorePlan::Direct(file) => {
                self.spawn_session_windows(*file, None, window, cx);
            }
            RestorePlan::Prompt(file, crash) => {
                self.spawn_session_windows(*file, Some(crash), window, cx);
            }
        }
    }

    /// 打开会话里记录的其余窗口（位置在屏幕外的拉回主屏幕），窗口就绪后统一恢复：
    /// 无崩溃快照 → 各窗口直接装入自己的会话片段；有 → 在主窗口弹一次恢复对话框
    /// （列表覆盖全部窗口的未保存文档），「恢复 / 忽略」后各窗口的文档回到原来的窗口。
    fn spawn_session_windows(
        &mut self,
        file: session::SessionFileV2,
        crash: Option<Vec<SnapshotEntry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut windows = file.windows;
        if windows.is_empty() {
            return;
        }
        let first = windows.remove(0);
        // 其余窗口的矩形：越界拉回主屏幕；没有记录时级联错开（v1 兼容路径只有一个窗口，走不到）。
        // 后台测试模式：一律放到所有显示器之外（不拉回屏幕、不级联）。
        let screen = state::main_screen_bounds(cx);
        let current = window.window_bounds().get_bounds();
        let mut pairs: Vec<(Bounds<Pixels>, WindowSession)> = Vec::new();
        for piece in windows {
            let raw = piece
                .bounds
                .as_ref()
                .and_then(|rect| rect.to_window_bounds())
                .map(|bounds| bounds.get_bounds())
                .unwrap_or_else(|| state::cascaded_bounds(current));
            let placed = if bgtest::enabled() {
                bgtest::window_bounds(raw, cx).get_bounds()
            } else {
                screen
                    .map(|screen| state::clamp_to_screen(raw, screen))
                    .unwrap_or(raw)
            };
            pairs.push((placed, piece));
        }
        let main_handle = self.window_handle;
        cx.spawn_in(window, async move |_weak, cx| {
            let mut opened: Vec<(AnyWindowHandle, WindowSession)> = Vec::new();
            for (bounds, piece) in pairs {
                let task = match cx.update(|_window, cx| {
                    gpui_kit::open_window(
                        app_window_options(WindowBounds::Windowed(bounds)),
                        cx,
                        |window, cx| cx.new(|cx| Workbench::new_extra(window, cx)),
                    )
                }) {
                    Ok(task) => task,
                    Err(_) => return,
                };
                match task.await {
                    Ok((handle, _view)) => opened.push((handle, piece)),
                    Err(_) => return,
                }
            }
            // 此刻可能仍处在新窗口的打开更新周期里（weak.update_in 会绑到错误的
            // 窗口），defer 到最外层更新结束后，再在主窗口里编排恢复 / 对话框。
            let _ = cx.update(|_window, cx| {
                cx.defer(move |cx| {
                    state::update_workbench(main_handle, cx, |this, window, cx| {
                        this.on_session_windows_opened(opened, first, crash, window, cx);
                    });
                });
            });
        })
        .detach();
    }

    /// 会话窗口全部就绪：无崩溃快照直接恢复；有则暂存待恢复片段并弹一次恢复对话框。
    fn on_session_windows_opened(
        &mut self,
        opened: Vec<(AnyWindowHandle, WindowSession)>,
        first: WindowSession,
        crash: Option<Vec<SnapshotEntry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        log::debug!(
            "session windows opened: cx.windows={:?} opened={:?}",
            cx.windows()
                .iter()
                .map(|w| w.window_id().as_u64())
                .collect::<Vec<_>>(),
            opened
                .iter()
                .map(|(h, _)| h.window_id().as_u64())
                .collect::<Vec<_>>()
        );
        let mut pieces = opened;
        pieces.insert(0, (self.window_handle, first));
        match crash {
            None => {
                self.restore_pieces_now(pieces, Vec::new(), Vec::new(), window, cx);
            }
            Some(crash) => {
                log::info!("crash restore dialog: {} entries in {} windows", crash.len(), pieces.len());
                self.restore_pieces = Some(pieces);
                // 主窗口带到前台，保证恢复对话框可见（后台测试模式跳过：不抢前台）。
                if !bgtest::enabled() {
                    window.activate_window();
                }
                self.show_restore_dialog(crash, window, cx);
            }
        }
    }

    /// 崩溃恢复对话框：列出内容与保存态不同的快照（跨窗口统一一份），两个按钮「忽略 / 恢复」。
    fn show_restore_dialog(
        &mut self,
        crash: Vec<SnapshotEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names: Vec<String> = crash
            .iter()
            .map(|entry| {
                entry
                    .path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .or_else(|| entry.untitled_name.clone())
                    .unwrap_or_else(|| "未命名".to_string())
            })
            .collect();
        log::debug!("show_restore_dialog: {} files", names.len());
        let entity = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let palette = theme::palette(cx);
            let restore_this = entity.clone();
            let ignore_this = entity.clone();
            let crash_restore = crash.clone();
            let crash_ignore = crash.clone();
            let mut lines = String::from("上次未正常退出，以下文档有未保存的修改：\n");
            for name in &names {
                lines.push_str(&format!("· {name}\n"));
            }
            lines.push_str("要恢复这些内容吗？");
            dialog
                .title("恢复未保存的更改")
                .bg(palette.elevated)
                .overlay_closable(false)
                .child(
                    div()
                        .text_color(palette.fg_secondary)
                        .child(lines),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("restore-ignore")
                                .label("忽略")
                                .on_click(move |_, window, cx| {
                                    let entries = crash_ignore.clone();
                                    window.close_dialog(cx);
                                    let _ = ignore_this.update(cx, |this, cx| {
                                        this.on_restore_ignored(entries, window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("restore-apply")
                                .primary()
                                .label("恢复")
                                .on_click(move |_, window, cx| {
                                    let entries = crash_restore.clone();
                                    window.close_dialog(cx);
                                    let _ = restore_this.update(cx, |this, cx| {
                                        this.on_restore_confirmed(entries, window, cx);
                                    });
                                }),
                        ),
                )
        });
    }

    /// 「忽略」：丢弃这些快照，其余标签按会话恢复。
    fn on_restore_ignored(
        &mut self,
        crash: Vec<SnapshotEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for entry in &crash {
            let Some(base) = Self::session_base() else {
                break;
            };
            cx.global_mut::<AppState>().snapshot_index.remove(&entry.key);
            session::delete_snapshot(&base, &entry.key);
        }
        if let Some(base) = Self::session_base() {
            let global = cx.global::<AppState>();
            session::write_index(&base, &global.snapshot_index);
        }
        // 这些文档不恢复（跳过），其余标签照常；每个窗口的文档回到原来的窗口。
        let skip_keys = crash.iter().map(|entry| entry.key.clone()).collect();
        if let Some(pieces) = self.restore_pieces.take() {
            self.restore_pieces_now(pieces, Vec::new(), skip_keys, window, cx);
        }
    }

    /// 「恢复」：把这些快照内容装回编辑器（标为未保存），其余标签按会话恢复。
    fn on_restore_confirmed(
        &mut self,
        crash: Vec<SnapshotEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let overlay_keys = crash.iter().map(|entry| entry.key.clone()).collect();
        if let Some(pieces) = self.restore_pieces.take() {
            self.restore_pieces_now(pieces, overlay_keys, Vec::new(), window, cx);
        }
    }

    /// 把每个窗口的会话片段装回对应窗口（覆盖 / 跳过键按文档标识全局过滤）。
    fn restore_pieces_now(
        &mut self,
        pieces: Vec<(AnyWindowHandle, WindowSession)>,
        overlay_keys: Vec<String>,
        skip_keys: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        log::debug!(
            "restore pieces: self={}, plan={:?}",
            self.window_handle.window_id().as_u64(),
            pieces
                .iter()
                .map(|(handle, piece)| (
                    handle.window_id().as_u64(),
                    piece.docs.len()
                ))
                .collect::<Vec<_>>()
        );
        for (handle, piece) in pieces {
            if handle == self.window_handle {
                self.restore_session(
                    Box::new(piece),
                    overlay_keys.clone(),
                    skip_keys.clone(),
                    window,
                    cx,
                );
                continue;
            }
            // 其余窗口刚由 open_window 打开；若它的更新槽还被打开流程占用
            //（恢复跑在打开的更新周期内），defer 到最外层更新结束后再恢复。
            let restored = state::update_workbench(handle, cx, |this, window, cx| {
                this.restore_session(
                    Box::new(piece.clone()),
                    overlay_keys.clone(),
                    skip_keys.clone(),
                    window,
                    cx,
                );
            });
            if restored.is_none() {
                let overlay_keys = overlay_keys.clone();
                let skip_keys = skip_keys.clone();
                cx.defer(move |cx| {
                    state::update_workbench(handle, cx, |this, window, cx| {
                        this.restore_session(
                            Box::new(piece.clone()),
                            overlay_keys.clone(),
                            skip_keys.clone(),
                            window,
                            cx,
                        );
                    });
                });
            }
        }
    }

    /// 恢复本窗口的会话片段。`overlay_keys` 是要读快照内容的键；`skip_keys` 里的文档跳过不恢复。
    fn restore_session(
        &mut self,
        file: Box<WindowSession>,
        overlay_keys: Vec<String>,
        skip_keys: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.restoring {
            return;
        }
        log::debug!(
            "restore_session in window {}: docs={} active={:?}",
            self.window_handle.window_id().as_u64(),
            file.docs.len(),
            file.active
        );
        self.restoring = true;
        let base = Self::session_base();
        // 侧边栏状态按会话恢复。
        if let Some(panel) = file.sidebar_panel.as_deref() {
            self.workspace.sidebar_panel = match panel {
                "outline" => SidePanel::Outline,
                "search" => SidePanel::Search,
                _ => SidePanel::Files,
            };
        }
        self.workspace.sidebar_visible = file.sidebar_visible;

        cx.spawn_in(window, async move |weak, cx| {
            // 后台读取磁盘文件与快照内容；保留会话顺序（doc_index 对应 file.docs）。
            let wanted: Vec<(usize, SessionDoc)> = file.docs.iter().cloned().enumerate().collect();
            let overlays = overlay_keys;
            let skips = skip_keys;
            let base_for_tasks = base.clone();
            let loaded = cx
                .background_spawn(async move {
                    let mut out: Vec<RestoredDocData> = Vec::new();
                    for (doc_index, doc) in wanted {
                        let key = session::doc_key(doc.path.as_deref(), doc.untitled_name.as_deref());
                        if skips.iter().any(|skip| *skip == key) {
                            continue;
                        }
                        let mut snapshot_text = None;
                        if overlays.iter().any(|overlay| *overlay == key)
                            && let Some(base) = base_for_tasks.as_ref()
                        {
                            snapshot_text = session::read_snapshot(base, &key);
                        }
                        let disk = doc
                            .path
                            .as_deref()
                            .map(load_text_file)
                            .map(|result| result.ok())
                            .flatten();
                        out.push(RestoredDocData {
                            doc_index,
                            doc,
                            disk,
                            snapshot_text,
                        });
                    }
                    out
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.finish_restore(file, loaded, window, cx);
            });
        })
        .detach();
    }

    /// 装入恢复的文档（后台读取完成后在主线程执行）。
    fn finish_restore(
        &mut self,
        file: Box<WindowSession>,
        loaded: Vec<RestoredDocData>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut restored_ids: Vec<(usize, u64)> = Vec::new();
        for data in loaded {
            let RestoredDocData {
                doc_index,
                doc,
                disk,
                snapshot_text,
            } = data;
            match disk {
                Some(loaded) => {
                    let overlay = snapshot_text.filter(|text| *text != loaded.text);
                    let id = self.insert_loaded_doc_with_overlay(
                        doc.path.clone().unwrap_or_default(),
                        loaded,
                        overlay,
                        window,
                        cx,
                    );
                    restored_ids.push((doc_index, id));
                }
                None if doc.path.is_none() => {
                    // 未命名文档：有快照装入内容（保持未保存）；没有快照（干净会话）恢复空标签。
                    let text = snapshot_text.unwrap_or_default();
                    let id = self.insert_restored_untitled(
                        doc.untitled_name
                            .clone()
                            .unwrap_or_else(|| "未命名".to_string()),
                        text,
                        window,
                        cx,
                    );
                    restored_ids.push((doc_index, id));
                }
                None => {}
            }
        }
        // 视图模式与光标（尽力恢复：源码 / 纯文本直接定位，所见即所得暂不恢复光标）。
        for (doc_index, id) in &restored_ids {
            let Some(session_doc) = file.docs.get(*doc_index) else {
                continue;
            };
            if session_doc.view_mode.as_deref() == Some("source") {
                // 就地切换（EditorHandle 的 mode 是 Copy 字段，clone 上切换会丢）。
                if let Some(doc) = self.workspace.doc_mut(*id) {
                    doc.editor.toggle_mode(window, cx);
                }
            }
            if let Some((line, column)) = session_doc.cursor {
                let editor = self.workspace.doc(*id).map(|doc| doc.editor.clone());
                if let Some(editor) = editor {
                    editor.restore_cursor(line, column, window, cx);
                }
            }
        }
        // 激活会话记录的活动标签（标签顺序 = 会话里的 docs 顺序）。
        let active_id = restored_ids
            .iter()
            .find(|(doc_index, _)| Some(*doc_index) == file.active.as_ref().map(|index| *index))
            .map(|(_, id)| *id)
            .or_else(|| restored_ids.last().map(|(_, id)| *id));
        if let Some(id) = active_id {
            self.activate_doc(id, window, cx);
        }
        // 恢复期间已抑制会话写入；恢复完成后以当前状态写一次。
        self.restoring = false;
        self.update_session(cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    /// 从快照恢复未命名文档（保持「未保存」状态）。
    fn insert_restored_untitled(
        &mut self,
        name: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let editor_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("markdown")
                .line_number(true)
                .folding(true)
                .soft_wrap(false)
                .context_menu(false)
                .default_value(text.clone())
        });
        let view = cx.new(|cx| MarkdownView::new(&text, None, cx));
        let editor = EditorHandle::markdown(view.clone(), editor_state.clone());
        let id = self.workspace.alloc_doc_id();
        self.subscribe_editor(id, &editor_state, cx);
        self.subscribe_markdown_view(id, &view, cx);
        self.workspace.docs.push(OpenDoc {
            id,
            path: None,
            kind: DocKind::Markdown,
            dirty: !text.is_empty(),
            line_endings: LineEndings::Lf,
            editor,
            saved_text: String::new(),
            word_count: document::count_words(&text),
            untitled_name: Some(name.clone()),
            import_media: None,
        });
        // 恢复的未命名编号并入全局计数（编号跨窗口唯一、不回退）。
        if let Some(number) = name.strip_prefix("未命名-").and_then(|raw| raw.parse::<u32>().ok()) {
            cx.global_mut::<AppState>().observe_untitled(number);
        }
        id
    }

    // ---- 工作区 / 资源管理器 ----

    pub(crate) fn open_initial_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if path.is_dir() {
            self.set_workspace_root(path, window, cx);
        } else if path.is_file() {
            self.open_path(path, window, cx);
        } else {
            log::warn!("path from command line does not exist: {}", path.display());
            window.push_notification(
                Notification::error(format!("路径不存在：{}", path.display()))
                    .title("无法打开路径"),
                cx,
            );
        }
    }

    pub(crate) fn set_workspace_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let root = normalize_path(&root);
        self.workspace.root = Some(root.clone());
        self.workspace.explorer.set_root(root.clone());
        self.load_dir(root.clone(), window, cx);
        self.watch_root(root, window, cx);
        self.pending_explorer_rename = None;
        self.invalidate_quick_open_index(window, cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.root = None;
        self.workspace.explorer.clear();
        self.watcher = None;
        self.sidebar_drag = None;
        self.pending_explorer_rename = None;
        self.invalidate_quick_open_index(window, cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    fn watch_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // 换根时丢弃旧 watcher，其回调持有的 Sender 随之释放，旧监听循环自然结束。
        self.watcher = None;
        let (tx, rx) = async_channel::unbounded::<()>();
        let watcher = match notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
            match event {
                Ok(event) if !matches!(event.kind, notify::EventKind::Access(_)) => {
                    let _ = tx.try_send(());
                }
                Ok(_) => {}
                Err(err) => log::warn!("file watcher error: {err}"),
            }
        }) {
            Ok(watcher) => watcher,
            Err(err) => {
                log::warn!("failed to create file watcher: {err}");
                return;
            }
        };
        let mut watcher = watcher;
        if let Err(err) = watcher.watch(&root, RecursiveMode::Recursive) {
            log::warn!("failed to watch {}: {err}", root.display());
            return;
        }
        self.watcher = Some(watcher);

        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            while rx.recv().await.is_ok() {
                // 去抖：收集同一批变更事件，避免一次保存触发多次刷新。
                while rx.try_recv().is_ok() {}
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                while rx.try_recv().is_ok() {}
                let _ = this.update_in(cx, |this, window, cx| {
                    this.refresh_explorer(window, cx);
                    this.reload_externally_changed_docs(window, cx);
                });
            }
        })
        .detach();
    }

    fn reload_externally_changed_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let docs = self
            .workspace
            .docs
            .iter()
            .filter_map(|doc| doc.path.clone().map(|path| (doc.id, path)))
            .collect::<Vec<_>>();
        if docs.is_empty() {
            return;
        }
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let files = cx
                .background_spawn(async move {
                    docs.into_iter()
                        .map(|(id, path)| {
                            let result = load_text_file(&path);
                            (id, path, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (id, path, result) in files {
                    let Ok(loaded) = result else {
                        continue;
                    };
                    let Some(doc) = this.workspace.doc(id) else {
                        continue;
                    };
                    if doc.path.as_deref() != Some(path.as_path()) {
                        continue;
                    }
                    let dirty = doc.dirty;
                    let title = doc.title();
                    let saved_text = doc.saved_text.clone();
                    if dirty {
                        // 有未保存修改且磁盘内容变了：只提示，不覆盖编辑器内容。
                        if loaded.text != saved_text {
                            window.push_notification(
                                Notification::warning(format!("文件已在磁盘上修改：{title}"))
                                    .title("文件已更改"),
                                cx,
                            );
                        }
                        continue;
                    }
                    let current = this
                        .workspace
                        .doc(id)
                        .map(|doc| doc.editor.text(cx))
                        .unwrap_or_default();
                    if loaded.text == current {
                        // 自己保存触发的回环：内容一致，不需要重新加载。
                        continue;
                    }
                    if let Some(doc) = this.workspace.doc_mut(id) {
                        doc.line_endings = loaded.line_endings;
                        doc.editor.reset_text(loaded.text.clone(), window, cx);
                        doc.saved_text = loaded.text;
                        doc.word_count = document::count_words(&doc.saved_text);
                        doc.dirty = false;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn load_dir(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workspace.explorer.loading.insert(path.clone()) {
            return;
        }
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let (path, result) = cx
                .background_spawn(async move {
                    let result = read_dir_sorted(&path);
                    (path, result)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.workspace.explorer.loading.remove(&path);
                match result {
                    Ok(entries) => {
                        this.workspace.explorer.entries.insert(path, entries);
                    }
                    Err(err) => {
                        log::warn!("failed to read directory {}: {err}", path.display());
                        this.workspace.explorer.entries.insert(path, Vec::new());
                    }
                }
                this.workspace.explorer.rebuild_rows();
                this.maybe_complete_pending_rename(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn on_explorer_row_click(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        is_root: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.explorer.selected = Some(path.clone());
        if is_dir {
            if is_root {
                self.workspace.explorer.root_expanded = !self.workspace.explorer.root_expanded;
                self.workspace.explorer.rebuild_rows();
                if self.workspace.explorer.root_expanded
                    && !self.workspace.explorer.entries.contains_key(&path)
                {
                    self.load_dir(path, window, cx);
                }
            } else {
                let was_expanded = self.workspace.explorer.expanded.contains(&path);
                if was_expanded {
                    self.workspace.explorer.expanded.remove(&path);
                } else {
                    self.workspace.explorer.expanded.insert(path.clone());
                    if !self.workspace.explorer.entries.contains_key(&path) {
                        self.load_dir(path, window, cx);
                    }
                }
                self.workspace.explorer.rebuild_rows();
            }
            cx.notify();
        } else {
            cx.notify();
            self.open_path(path, window, cx);
        }
    }

    pub(crate) fn refresh_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_quick_open_index(window, cx);
        let Some(root) = self.workspace.root.clone() else {
            return;
        };
        let mut dirs = vec![root];
        for dir in &self.workspace.explorer.expanded {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let results = cx
                .background_spawn(async move {
                    dirs.into_iter()
                        .map(|dir| {
                            let entries = read_dir_sorted(&dir);
                            (dir, entries)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let explorer = &mut this.workspace.explorer;
                explorer.entries.clear();
                for (dir, result) in results {
                    match result {
                        Ok(entries) => {
                            explorer.entries.insert(dir, entries);
                        }
                        Err(err) => {
                            log::warn!("failed to read directory {}: {err}", dir.display());
                        }
                    }
                }
                if explorer.selected.as_ref().is_some_and(|path| !path.exists()) {
                    explorer.selected = None;
                }
                explorer.rebuild_rows();
                this.maybe_complete_pending_rename(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 区头“新建文件 / 新建文件夹”按钮：进入行内命名流程，不再直接生成默认名。
    pub(crate) fn create_explorer_entry(
        &mut self,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target_dir) = self.workspace.explorer.target_directory() else {
            return;
        };
        self.begin_new_entry(target_dir, is_dir, window, cx);
    }

    // ---- 资源管理器右键菜单与行内命名 ----

    /// 资源管理器行被右键：未选中时先选中它（由调用方在菜单构建前调用）。
    fn select_explorer_row(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.workspace.explorer.selected.as_deref() != Some(path) {
            self.workspace.explorer.selected = Some(path.to_path_buf());
            cx.notify();
        }
    }

    pub(crate) fn build_sidebar_context_menu(
        &mut self,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        let target = if self.workspace.root.is_some() {
            ExplorerMenuTarget::Blank
        } else {
            ExplorerMenuTarget::NoWorkspace
        };
        self.build_explorer_menu(target, menu, cx)
    }

    pub(crate) fn build_row_context_menu(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        menu: PopupMenu,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        self.select_explorer_row(&path, cx);
        let target = if is_dir {
            ExplorerMenuTarget::Folder(path)
        } else {
            ExplorerMenuTarget::File(path)
        };
        self.build_explorer_menu(target, menu, cx)
    }

    fn build_explorer_menu(
        &mut self,
        target: ExplorerMenuTarget,
        mut menu: PopupMenu,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        let weak = cx.entity().downgrade();
        for entry in menus::explorer_menu(&target) {
            match entry {
                MenuEntry::Separator => {
                    menu = menu.separator();
                }
                MenuEntry::Item { action, label } => {
                    let mut item = PopupMenuItem::new(label);
                    if let Some(shortcut_action) = explorer_shortcut_action(action) {
                        item = item.action(shortcut_action);
                    }
                    let handler_weak = weak.clone();
                    let handler_target = target.clone();
                    item = item.on_click(move |_, window, cx| {
                        let _ = handler_weak.update(cx, |this, cx| {
                            this.on_explorer_menu_action(action, handler_target.clone(), window, cx);
                        });
                    });
                    menu = menu.item(item);
                }
            }
        }
        menu
    }

    fn on_explorer_menu_action(
        &mut self,
        action: MenuAction,
        target: ExplorerMenuTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MenuAction::Open => {
                if let ExplorerMenuTarget::File(path) = target {
                    self.open_path(path, window, cx);
                }
            }
            MenuAction::OpenWithDefault => {
                if let Some(path) = menu_target_path(&target) {
                    self.open_with_default_app(&path, window, cx);
                }
            }
            MenuAction::RevealInFinder => {
                if let Some(path) = menu_target_path(&target) {
                    self.reveal_in_finder(&path, window, cx);
                }
            }
            MenuAction::CopyPath => {
                if let Some(path) = menu_target_path(&target) {
                    let text = path.to_string_lossy().into_owned();
                    // 后台测试模式：复制写入隔离文件，不碰系统剪贴板。
                    if bgtest::enabled() {
                        bgtest::copy_text(&text, cx);
                    } else {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }
            }
            MenuAction::CopyRelativePath => {
                    if let Some(path) = menu_target_path(&target) {
                        let relative = self
                            .workspace
                            .root
                            .as_ref()
                            .and_then(|root| path.strip_prefix(root).ok())
                            .map(|rest| {
                                let text = rest.to_string_lossy().into_owned();
                                if text.is_empty() { ".".to_string() } else { text }
                            })
                            .unwrap_or_else(|| path.to_string_lossy().into_owned());
                        // 后台测试模式：复制写入隔离文件，不碰系统剪贴板。
                        if bgtest::enabled() {
                            bgtest::copy_text(&relative, cx);
                        } else {
                            cx.write_to_clipboard(ClipboardItem::new_string(relative));
                        }
                    }
            }
            MenuAction::Rename => {
                if let Some(path) = menu_target_path(&target) {
                    self.begin_rename_entry(path, window, cx);
                }
            }
            MenuAction::Delete => {
                if let Some(path) = menu_target_path(&target) {
                    let is_dir = match &target {
                        ExplorerMenuTarget::File(_) => false,
                        ExplorerMenuTarget::Folder(_) => true,
                        _ => path.is_dir(),
                    };
                    self.prompt_delete_entry(path, is_dir, window, cx);
                }
            }
            MenuAction::NewFile | MenuAction::NewFolder => {
                let is_dir_new = action == MenuAction::NewFolder;
                let dir = match &target {
                    ExplorerMenuTarget::File(path) => path.parent().map(Path::to_path_buf),
                    ExplorerMenuTarget::Folder(path) => Some(path.clone()),
                    ExplorerMenuTarget::Blank => self.workspace.root.clone(),
                    ExplorerMenuTarget::NoWorkspace => None,
                };
                if let Some(dir) = dir {
                    self.begin_new_entry(dir, is_dir_new, window, cx);
                }
            }
            MenuAction::Refresh => self.refresh_explorer(window, cx),
            MenuAction::OpenFile => self.prompt_open_files(window, cx),
            MenuAction::OpenFolder => self.prompt_open_folder(window, cx),
            _ => {}
        }
    }

    fn open_with_default_app(&mut self, path: &Path, _window: &mut Window, cx: &mut Context<Self>) {
        // gpui 的跨平台实现：Windows 走 shell 打开、Linux 走 xdg-open。
        cx.open_with_system(path);
    }

    fn reveal_in_finder(&mut self, path: &Path, _window: &mut Window, cx: &mut Context<Self>) {
        // gpui 的跨平台实现：macOS Finder 高亮、Windows 资源管理器高亮、Linux xdg-open。
        cx.reveal_path(path);
    }

    /// 展开从工作区根到 `dir`（含 `dir` 本身）的目录链。
    fn expand_to_directory(&mut self, dir: &Path) {
        let Some(root) = self.workspace.root.clone() else {
            return;
        };
        let mut ancestors = Vec::new();
        let mut current = Some(dir.to_path_buf());
        while let Some(path) = current {
            let done = path == root;
            ancestors.push(path.clone());
            if done {
                break;
            }
            current = path.parent().map(Path::to_path_buf);
        }
        if ancestors.last().map(PathBuf::as_path) != Some(root.as_path()) {
            return;
        }
        self.workspace.explorer.root_expanded = true;
        for path in ancestors {
            if path != root {
                self.workspace.explorer.expanded.insert(path);
            }
        }
    }

    fn row_for_path(&self, path: &Path) -> Option<ExplorerRow> {
        self.workspace
            .explorer
            .rows
            .iter()
            .find(|row| !row.is_new && row.path == path)
            .cloned()
    }

    /// 进入重命名行内输入。
    pub(crate) fn begin_rename_entry(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.row_for_path(&path).is_none() {
            return;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 只选中不含扩展名的主干；文件夹 / 无扩展名选中整个名字。
        let stem_len = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().len())
            .unwrap_or(name.len())
            .min(name.len());
        self.start_inline_edit(
            InlineEditKind::Rename,
            path.clone(),
            name,
            Some(0..stem_len),
            window,
            cx,
        );
        self.workspace.explorer.selected = Some(path);
        cx.notify();
    }

    /// 进入新建文件 / 文件夹行内输入；目标目录折叠时先展开。
    pub(crate) fn begin_new_entry(
        &mut self,
        parent_dir: PathBuf,
        is_dir_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.root.is_none() {
            return;
        }
        self.expand_to_directory(&parent_dir);
        let kind = if is_dir_new {
            InlineEditKind::NewFolder
        } else {
            InlineEditKind::NewFile
        };
        self.start_inline_edit(kind, parent_dir.clone(), String::new(), None, window, cx);
        self.workspace.explorer.rebuild_rows();
        if !self.workspace.explorer.entries.contains_key(&parent_dir) {
            self.load_dir(parent_dir, window, cx);
        }
        cx.notify();
    }

    fn start_inline_edit(
        &mut self,
        kind: InlineEditKind,
        path: PathBuf,
        initial: String,
        select: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.explorer_edit_focused = false;
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .context_menu(false)
                .placeholder("输入名称")
                .default_value(initial);
            if let Some(range) = select {
                state.set_selected_range(range, cx);
            }
            state
        });
        self.explorer_edit_id += 1;
        let edit_id = self.explorer_edit_id;
        let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
            this.on_explorer_edit_event(edit_id, input, event, window, cx);
        });
        self.workspace.explorer.editing = Some(InlineEdit {
            id: edit_id,
            kind,
            input: input.clone(),
            path,
            _subs: vec![sub],
        });
        let this = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
            let _ = this.update(cx, |_, cx| cx.notify());
        });
    }

    fn on_explorer_edit_event(
        &mut self,
        edit_id: u64,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches = self.workspace.explorer.editing.as_ref().is_some_and(|edit| {
            edit.id == edit_id && edit.input.entity_id() == input.entity_id()
        });
        if !matches {
            return;
        }
        match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                self.confirm_explorer_edit(window, cx);
            }
            _ => {}
        }
    }

    /// 取消当前行内编辑（Esc / 空名称）。
    pub(crate) fn cancel_explorer_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.explorer.editing.take().is_some() {
            self.explorer_edit_focused = false;
            self.workspace.explorer.rebuild_rows();
            self.explorer_focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Esc 动作从输入框冒泡上来时调用；返回是否消费了这次 Esc。
    pub(crate) fn cancel_explorer_edit_from_key(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.workspace.explorer.editing.is_some() {
            self.cancel_explorer_edit(window, cx);
            true
        } else {
            false
        }
    }

    /// 校验名称：空由调用方当作取消；返回 Err 时通知“无效的名称”。
    fn validate_entry_name(&self, name: &str) -> bool {
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.chars().any(|ch| ch == '/' || ch.is_control())
    }

    fn refocus_explorer_edit(&mut self, edit_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self
            .workspace
            .explorer
            .editing
            .as_ref()
            .filter(|edit| edit.id == edit_id)
            .map(|edit| edit.input.clone())
        else {
            return;
        };
        let this = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
            let _ = this.update(cx, |_, cx| cx.notify());
        });
    }

    /// Enter / 失焦时确认行内输入。
    pub(crate) fn confirm_explorer_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.workspace.explorer.editing.as_ref() else {
            return;
        };
        let raw = edit.input.read(cx).value().to_string();
        let name = raw.trim().to_string();
        let edit_id = edit.id;
        let kind = edit.kind;
        let path = edit.path.clone();

        if name.is_empty() {
            self.cancel_explorer_edit(window, cx);
            return;
        }
        if !self.validate_entry_name(&name) {
            window.push_notification(
                Notification::warning("无效的名称").title("资源管理器"),
                cx,
            );
            self.refocus_explorer_edit(edit_id, window, cx);
            return;
        }

        let (old_path, target_dir) = match kind {
            InlineEditKind::Rename => {
                // 名字没变等同取消。
                let current_name = path
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if name == current_name {
                    self.cancel_explorer_edit(window, cx);
                    return;
                }
                let parent = path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| path.clone());
                (Some(path.clone()), parent)
            }
            InlineEditKind::NewFile | InlineEditKind::NewFolder => (None, path.clone()),
        };
        let new_path = target_dir.join(&name);

        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let outcome = cx
                .background_spawn(async move {
                    let existing = std::fs::symlink_metadata(&new_path).is_ok();
                    let same_file = existing
                        && old_path.as_ref().is_some_and(|old| {
                            match (
                                std::fs::canonicalize(old),
                                std::fs::canonicalize(&new_path),
                            ) {
                                (Ok(a), Ok(b)) => a == b,
                                _ => false,
                            }
                        });
                    if existing && !same_file {
                        return EditOutcome::Occupied(name.clone());
                    }
                    match kind {
                        InlineEditKind::Rename => {
                            let old = old_path.clone().unwrap_or_else(|| new_path.clone());
                            match std::fs::rename(&old, &new_path) {
                                Ok(()) => EditOutcome::Success {
                                    new_path,
                                    dir: target_dir,
                                    kind,
                                    old_path: Some(old),
                                },
                                Err(err) => EditOutcome::Failed(err.to_string()),
                            }
                        }
                        InlineEditKind::NewFile => {
                            match std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&new_path)
                            {
                                Ok(_) => EditOutcome::Success {
                                    new_path,
                                    dir: target_dir,
                                    kind,
                                    old_path: None,
                                },
                                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                                    EditOutcome::Occupied(name.clone())
                                }
                                Err(err) => EditOutcome::Failed(err.to_string()),
                            }
                        }
                        InlineEditKind::NewFolder => match std::fs::create_dir(&new_path) {
                            Ok(()) => EditOutcome::Success {
                                new_path,
                                dir: target_dir,
                                kind,
                                old_path: None,
                            },
                            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                                EditOutcome::Occupied(name.clone())
                            }
                            Err(err) => EditOutcome::Failed(err.to_string()),
                        },
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_explorer_edit(edit_id, outcome, window, cx);
            });
        })
        .detach();
    }

    fn finish_explorer_edit(
        &mut self,
        edit_id: u64,
        outcome: EditOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let still_editing = self
            .workspace
            .explorer
            .editing
            .as_ref()
            .is_some_and(|edit| edit.id == edit_id);
        let kind = self.workspace.explorer.editing.as_ref().map(|edit| edit.kind);
        match outcome {
            EditOutcome::Success {
                new_path,
                dir,
                kind,
                old_path,
            } => {
                if still_editing {
                    self.workspace.explorer.editing = None;
                    self.explorer_edit_focused = false;
                }
                match kind {
                    InlineEditKind::Rename => {
                        if let Some(old_path) = old_path {
                            self.handle_renamed_path(old_path, new_path, window, cx);
                        }
                    }
                    InlineEditKind::NewFile | InlineEditKind::NewFolder => {
                        self.handle_created_entry(
                            new_path,
                            dir,
                            kind == InlineEditKind::NewFile,
                            window,
                            cx,
                        );
                    }
                }
            }
            EditOutcome::Occupied(name) => {
                if still_editing {
                    window.push_notification(
                        Notification::warning(format!("名称已被占用：{name}")).title("资源管理器"),
                        cx,
                    );
                    self.refocus_explorer_edit(edit_id, window, cx);
                }
            }
            EditOutcome::Failed(err) => {
                if still_editing {
                    let title = match kind {
                        Some(InlineEditKind::Rename) => "重命名失败",
                        _ => "新建失败",
                    };
                    window.push_notification(
                        Notification::error(format!("{title}：{err}")).title("资源管理器"),
                        cx,
                    );
                    self.refocus_explorer_edit(edit_id, window, cx);
                }
            }
        }
    }

    fn handle_created_entry(
        &mut self,
        new_path: PathBuf,
        dir: PathBuf,
        is_file: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.expand_to_directory(&dir);
        if let Some(entries) = self.workspace.explorer.entries.get_mut(&dir)
            && !entries.iter().any(|entry| entry.path == new_path)
        {
            entries.push(FsEntry {
                path: new_path.clone(),
                name: new_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                is_dir: !is_file,
            });
            sort_entries(entries);
        }
        self.workspace.explorer.selected = Some(new_path.clone());
        self.workspace.explorer.rebuild_rows();
        self.load_dir(dir, window, cx);
        cx.notify();
        if is_file {
            self.open_path(new_path, window, cx);
        } else {
            self.explorer_focus.focus(window, cx);
        }
    }

    /// 把 `old` 及其子路径映射到 `new` 下。
    fn remap_under(path: &Path, old: &Path, new: &Path) -> PathBuf {
        if path == old {
            new.to_path_buf()
        } else if let Ok(rest) = path.strip_prefix(old) {
            new.join(rest)
        } else {
            path.to_path_buf()
        }
    }

    /// 重命名成功后：同步标签页路径/标题/语言、资源管理器缓存与选中项。
    fn handle_renamed_path(
        &mut self,
        old: PathBuf,
        new: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let affected: Vec<(u64, PathBuf)> = self
            .workspace
            .docs
            .iter()
            .filter_map(|doc| {
                let path = doc.path.as_ref()?;
                if path == &old || path.strip_prefix(&old).is_ok() {
                    Some((doc.id, Self::remap_under(path, &old, &new)))
                } else {
                    None
                }
            })
            .collect();

        for (id, new_doc_path) in affected {
            let kind_changed = DocKind::from_path(&new_doc_path);
            if let Some(doc) = self.workspace.doc_mut(id) {
                doc.path = Some(new_doc_path.clone());
                doc.kind = kind_changed;
                doc.untitled_name = None;
            }
            let language = language_for_path(Some(&new_doc_path));
            let language_changed = self
                .workspace
                .doc(id)
                .is_some_and(|doc| doc.editor.language_name() != language.display);
            let mut converted_to_markdown = false;
            if language_changed {
                converted_to_markdown = language.id == "markdown";
                if let Some(doc) = self.workspace.doc_mut(id) {
                    doc.editor.set_language(language, window, cx);
                }
            }
            if let Some(doc) = self.workspace.doc(id) {
                doc.editor
                    .set_doc_dir(new_doc_path.parent().map(Path::to_path_buf), cx);
                if converted_to_markdown
                    && let Some(view) = doc.editor.markdown_view()
                {
                    self.subscribe_markdown_view(id, &view, cx);
                }
            }
        }

        // 更新资源管理器缓存中的路径，避免等待 watcher 刷新时选中丢失。
        let explorer = &mut self.workspace.explorer;
        let entries = std::mem::take(&mut explorer.entries);
        for (dir, list) in entries {
            let new_dir = Self::remap_under(&dir, &old, &new);
            let updated = list
                .into_iter()
                .map(|mut entry| {
                    entry.path = Self::remap_under(&entry.path, &old, &new);
                    entry
                })
                .collect();
            explorer.entries.insert(new_dir, updated);
        }
        let expanded = std::mem::take(&mut explorer.expanded);
        for dir in expanded {
            explorer.expanded.insert(Self::remap_under(&dir, &old, &new));
        }
        if let Some(selected) = explorer.selected.take() {
            explorer.selected = Some(Self::remap_under(&selected, &old, &new));
        }

        let root_renamed = self.workspace.root.as_deref() == Some(old.as_path());
        if root_renamed {
            self.workspace.root = Some(new.clone());
            self.workspace.explorer.root = Some(new.clone());
            self.watch_root(new.clone(), window, cx);
        }
        if cx
            .global::<AppState>()
            .settings
            .recent_files
            .iter()
            .any(|path| path == &old || path.starts_with(&old))
        {
            cx.global_mut::<AppState>().settings.remap_recent_path(&old, &new);
            self.persist_settings_snapshot(cx);
        }
        self.workspace.explorer.rebuild_rows();
        self.refresh_explorer(window, cx);
        self.explorer_focus.focus(window, cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    /// 弹出删除确认对话框；默认焦点在“取消”。
    pub(crate) fn prompt_delete_entry(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let entity = cx.entity();
        let cancel_focus = cx.focus_handle();
        let initial_focus = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            let palette = theme::palette(cx);
            if initial_focus.replace(false) {
                cancel_focus.clone().focus(window, cx);
            }
            let delete_this = entity.clone();
            let delete_path = path.clone();
            let body = if is_dir {
                "其中的所有内容都会移到废纸篓。"
            } else {
                "文件将被移到废纸篓。"
            };
            dialog
                .title(format!("删除“{name}”？"))
                .bg(palette.elevated)
                .child(
                    div()
                        .text_color(palette.fg_secondary)
                        .child(body),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("delete-cancel")
                                .label("取消")
                                .track_focus(&cancel_focus.clone())
                                .on_click(|_, window, cx| {
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("delete-confirm")
                                .label("删除")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = delete_this.update(cx, |this, cx| {
                                        this.perform_delete_entry(
                                            delete_path.clone(),
                                            is_dir,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
        });
    }

    fn perform_delete_entry(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delete_path = path.clone();
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = cx
                .background_spawn(async move {
                    // 后台测试模式：移入隔离「废纸篓」目录；未设置时该操作不可用。
                    if bgtest::enabled() {
                        bgtest::move_to_trash(&delete_path)
                    } else {
                        trash::delete(&delete_path).map_err(|err| err.to_string())
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.handle_deleted_entry(path, is_dir, window, cx),
                Err(err) => window.push_notification(
                    Notification::error(format!("删除失败：{err}")).title("资源管理器"),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// 删除成功后处理已打开标签与资源管理器状态。
    fn handle_deleted_entry(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx
            .global::<AppState>()
            .settings
            .recent_files
            .iter()
            .any(|existing| existing == &path || existing.starts_with(&path))
        {
            cx.global_mut::<AppState>().settings.remove_recent_path(&path);
            self.persist_settings_snapshot(cx);
        }
        let affected: Vec<(u64, bool, String)> = self
            .workspace
            .docs
            .iter()
            .filter_map(|doc| {
                let doc_path = doc.path.as_deref()?;
                let hit = doc_path == path.as_path()
                    || (is_dir && doc_path.strip_prefix(&path).is_ok());
                hit.then(|| (doc.id, doc.dirty, doc.title()))
            })
            .collect();
        for (id, dirty, title) in affected {
            if !dirty {
                self.close_doc(id, window, cx);
                continue;
            }
            let number = cx.global_mut::<AppState>().next_untitled();
            if let Some(doc) = self.workspace.doc_mut(id) {
                doc.path = None;
                doc.untitled_name = Some(format!("未命名-{number}"));
                doc.dirty = true;
                doc.editor.set_doc_dir(None, cx);
            }
            window.push_notification(
                Notification::warning(format!(
                    "文件已删除，未保存的内容保留在“{title}”标签中"
                ))
                .title("文件已删除"),
                cx,
            );
        }

        if self.workspace.root.as_deref() == Some(path.as_path()) {
            self.close_folder(window, cx);
            self.refresh_menus(window, cx);
            cx.notify();
            return;
        }

        let explorer = &mut self.workspace.explorer;
        if let Some(parent) = path.parent()
            && let Some(entries) = explorer.entries.get_mut(parent)
        {
            entries.retain(|entry| entry.path != path);
        }
        explorer.entries.retain(|dir, _| {
            dir != &path && !(is_dir && dir.strip_prefix(&path).is_ok())
        });
        explorer
            .expanded
            .retain(|dir| dir != &path && !(is_dir && dir.strip_prefix(&path).is_ok()));
        if explorer
            .selected
            .as_ref()
            .is_some_and(|sel| sel == &path || (is_dir && sel.strip_prefix(&path).is_ok()))
        {
            explorer.selected = None;
        }
        explorer.rebuild_rows();
        self.refresh_explorer(window, cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    // ---- 原生菜单：文件操作 / 保存全部 / 复制与选择 / 窗口 ----

    fn active_doc_path(&self) -> Option<PathBuf> {
        self.workspace.active_doc().and_then(|doc| doc.path.clone())
    }

    pub(crate) fn on_open_recent_file(
        &mut self,
        action: &OpenRecentFileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = action.path.clone();
        if !path.is_file() {
            window.push_notification(
                Notification::error(format!("文件不存在：{}", path.display())).title("无法打开文件"),
                cx,
            );
            cx.global_mut::<AppState>().settings.remove_recent_path(&path);
            self.persist_settings_snapshot(cx);
            self.refresh_menus(window, cx);
            return;
        }
        self.open_path(path, window, cx);
    }

    pub(crate) fn on_clear_recent_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.global_mut::<AppState>().settings.clear_recent_files();
        self.persist_settings_snapshot(cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    pub(crate) fn reveal_active_in_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_doc_path() {
            self.reveal_in_finder(&path, window, cx);
        }
    }

    /// 菜单「重新命名…」：工作区树内可定位时进入行内编辑，否则弹出对话框。
    pub(crate) fn rename_active_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_doc_path() else {
            return;
        };
        let tree_candidate = self
            .workspace
            .root
            .as_deref()
            .is_some_and(|root| path_inside_visible_tree(root, &path));
        if !tree_candidate {
            self.prompt_rename_dialog(path, window, cx);
            return;
        }
        if !self.workspace.sidebar_visible {
            self.workspace.sidebar_visible = true;
            self.persist_settings(window, cx);
        }
        if self.workspace.explorer.editing.is_some() {
            self.cancel_explorer_edit(window, cx);
        }
        if self.row_for_path(&path).is_some() {
            self.begin_rename_entry(path, window, cx);
            self.refresh_menus(window, cx);
            return;
        }
        self.pending_explorer_rename = Some(path.clone());
        if let Some(parent) = path.parent().map(Path::to_path_buf) {
            self.expand_to_directory(&parent);
            self.workspace.explorer.selected = Some(path.clone());
            self.workspace.explorer.rebuild_rows();
            if let Some(root) = self.workspace.root.clone() {
                let mut chain = Vec::new();
                let mut current = parent.clone();
                while current != root {
                    chain.push(current.clone());
                    let Some(next) = current.parent().map(Path::to_path_buf) else {
                        break;
                    };
                    if next == current {
                        break;
                    }
                    current = next;
                }
                chain.reverse();
                chain.insert(0, root);
                for dir in chain {
                    if !self.workspace.explorer.entries.contains_key(&dir) {
                        self.load_dir(dir, window, cx);
                    }
                }
            }
        }
        self.maybe_complete_pending_rename(window, cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    fn maybe_complete_pending_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.pending_explorer_rename.clone() else {
            return;
        };
        if self.workspace.explorer.editing.is_some() {
            return;
        }
        if self.row_for_path(&path).is_some() {
            self.pending_explorer_rename = None;
            self.begin_rename_entry(path, window, cx);
            self.refresh_menus(window, cx);
            cx.notify();
            return;
        }
        let parent_loaded = path
            .parent()
            .is_some_and(|parent| self.workspace.explorer.entries.contains_key(parent));
        if parent_loaded {
            self.pending_explorer_rename = None;
            if path.exists() {
                self.prompt_rename_dialog(path, window, cx);
            }
        }
    }

    fn refocus_rename_dialog(
        &mut self,
        input: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |_this, cx| {
                input.update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
            });
        });
    }

    /// 文件不在资源管理器中（工作区外或隐藏文件）：带文本框的小对话框重命名。
    fn prompt_rename_dialog(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let initial = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("输入名称")
                .default_value(initial)
        });
        let input_for_sub = input.clone();
        let path_for_sub = path.clone();
        let sub = cx.subscribe_in(&input, window, move |this, _input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.confirm_rename_dialog(path_for_sub.clone(), input_for_sub.clone(), window, cx);
            }
        });
        self.rename_dialog = Some((path.clone(), input.clone()));
        self._rename_dialog_sub = Some(sub);

        let confirm_entity = cx.entity();
        let cancel_entity = cx.entity();
        let input_for_widget = input.clone();
        let input_for_button = input.clone();
        let path_for_button = path.clone();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let palette = theme::palette(cx);
            let confirm_this = confirm_entity.clone();
            let cancel_this = cancel_entity.clone();
            let confirm_path = path_for_button.clone();
            let confirm_input = input_for_button.clone();
            dialog
                .title("重新命名")
                .bg(palette.elevated)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_SM))
                        .text_color(palette.fg_secondary)
                        .child("输入新的名称")
                        .child(
                            Input::new(&input_for_widget)
                                .id("rename-dialog-input")
                                .small()
                                .h(px(34.))
                                .px(px(10.))
                                .text_size(px(13.))
                                .aria_label("新名称"),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("rename-cancel")
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = cancel_this.update(cx, |this, _| {
                                        this.rename_dialog = None;
                                        this._rename_dialog_sub = None;
                                    });
                                }),
                        )
                        .child(
                            Button::new("rename-confirm")
                                .primary()
                                .label("重新命名")
                                .on_click(move |_, window, cx| {
                                    let _ = confirm_this.update(cx, |this, cx| {
                                        this.confirm_rename_dialog(
                                            confirm_path.clone(),
                                            confirm_input.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
        });
        self.refocus_rename_dialog(input, window, cx);
        cx.notify();
    }

    fn confirm_rename_dialog(
        &mut self,
        path: PathBuf,
        input: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches_current = self
            .rename_dialog
            .as_ref()
            .is_some_and(|(current_path, current_input)| {
                current_path == &path && current_input.entity_id() == input.entity_id()
            });
        if !matches_current {
            return;
        }
        let name = input.read(cx).value().trim().to_string();
        if name.is_empty() {
            window.close_dialog(cx);
            self.rename_dialog = None;
            return;
        }
        if !self.validate_entry_name(&name) {
            window.push_notification(Notification::warning("无效的名称").title("资源管理器"), cx);
            self.refocus_rename_dialog(input, window, cx);
            return;
        }
        let current_name = path
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name == current_name {
            window.close_dialog(cx);
            self.rename_dialog = None;
            return;
        }
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.clone());
        let new_path = parent.join(&name);
        if std::fs::symlink_metadata(&new_path).is_ok() {
            let same_file = match (std::fs::canonicalize(&path), std::fs::canonicalize(&new_path)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
            if !same_file {
                window.push_notification(
                    Notification::warning(format!("名称已被占用：{name}")).title("资源管理器"),
                    cx,
                );
                self.refocus_rename_dialog(input, window, cx);
                return;
            }
        }
        window.close_dialog(cx);
        self.rename_dialog = None;

        let this = cx.entity();
        let old = path.clone();
        let new_for_task = new_path.clone();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = cx
                .background_spawn(async move {
                    std::fs::rename(&old, &new_for_task).map_err(|err| err.to_string())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.handle_renamed_path(path.clone(), new_path.clone(), window, cx),
                Err(err) => window.push_notification(
                    Notification::error(format!("重命名失败：{err}")).title("资源管理器"),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(crate) fn prompt_move_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_doc_path() else {
            return;
        };
        // 测试钩子（仅 debug 构建）：直接移到指定文件夹，跳过系统文件夹选择面板。
        if cfg!(debug_assertions)
            && let Ok(target) = std::env::var("PD_EDITOR_TEST_MOVE_TARGET")
            && !target.trim().is_empty()
        {
            self.move_active_to(path, PathBuf::from(target), window, cx);
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("移到…".into()),
        });
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = receiver.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(dir) = paths.into_iter().next() {
                        this.move_active_to(path.clone(), dir, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => window.push_notification(
                    Notification::error(format!("无法打开文件夹选择器：{err}")),
                    cx,
                ),
                Err(_) => {}
            });
        })
        .detach();
    }

    fn move_active_to(
        &mut self,
        old: PathBuf,
        target_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = old.file_name().map(|name| name.to_os_string()) else {
            return;
        };
        let target_dir = normalize_path(&target_dir);
        let new_path = target_dir.join(name);
        if new_path == old {
            return;
        }
        if std::fs::symlink_metadata(&new_path).is_ok() {
            window.push_notification(
                Notification::error(format!(
                    "目标位置已存在同名文件：{}",
                    new_path.display()
                ))
                .title("移动失败"),
                cx,
            );
            return;
        }
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let old_for_task = old.clone();
            let new_for_task = new_path.clone();
            let result = cx
                .background_spawn(async move { move_file(&old_for_task, &new_for_task) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.handle_renamed_path(old.clone(), new_path.clone(), window, cx),
                Err(err) => window.push_notification(
                    Notification::error(format!("移动失败：{err}")).title("移动文件"),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(crate) fn delete_active_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_doc_path() {
            self.prompt_delete_entry(path, false, window, cx);
        }
    }

    pub(crate) fn close_all_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.workspace.docs.iter().map(|doc| doc.id).collect();
        if !ids.is_empty() {
            self.continue_close(CloseRequest::CloseMany(ids), window, cx);
        }
    }

    /// 保存全部：按标签顺序排队，逐个保存或进入另存为流程。
    pub(crate) fn save_all_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_all_queue = self
            .workspace
            .docs
            .iter()
            .filter(|doc| doc.dirty)
            .map(|doc| doc.id)
            .collect();
        self.continue_save_all(window, cx);
    }

    fn continue_save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let Some(id) = self.save_all_queue.first().copied() else {
                return;
            };
            let Some(doc) = self.workspace.doc(id) else {
                self.save_all_queue.remove(0);
                continue;
            };
            if !doc.dirty {
                self.save_all_queue.remove(0);
                continue;
            }
            if doc.path.is_some() {
                self.write_doc(id, None, AfterSave::SaveAllNext, window, cx);
            } else {
                self.prompt_save_as(id, AfterSave::SaveAllNext, window, cx);
            }
            return;
        }
    }

    pub(crate) fn copy_active_as(
        &mut self,
        kind: CopyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        if !doc.editor.is_editor_focused(window, cx) {
            return;
        }
        let text = match kind {
            CopyKind::PlainText => doc.editor.copy_as_plain_text(cx),
            CopyKind::Markdown => doc.editor.copy_as_markdown(cx),
            CopyKind::Html => doc.editor.copy_as_html(cx),
        };
        // 后台测试模式：复制写入隔离文件（未设置时丢弃），不碰系统剪贴板。
        if bgtest::enabled() {
            bgtest::copy_text(&text, cx);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub(crate) fn select_paragraph_in_active(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.workspace.active
            && let Some(editor) = self.workspace.doc(id).map(|doc| doc.editor.clone())
        {
            editor.select_paragraph(window, cx);
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn select_line_in_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspace.active
            && let Some(editor) = self.workspace.doc(id).map(|doc| doc.editor.clone())
        {
            editor.select_line(window, cx);
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    /// 格式菜单/快捷键：对当前编辑器执行格式操作。
    pub(crate) fn apply_format_in_active(
        &mut self,
        command: FormatCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        if !doc.editor.is_editor_focused(window, cx) {
            return;
        }
        let mut editor = doc.editor.clone();
        if editor.apply_format_command(command, window, cx) {
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    // ---- 查找与替换 ----

    pub(crate) fn find_is_open(&self) -> bool {
        self.find.as_ref().is_some_and(|find| find.open)
    }

    pub(crate) fn open_find_bar(
        &mut self,
        expand_replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.active_doc().is_none() {
            return;
        }
        if self.find.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .context_menu(false)
                    .placeholder("查找")
            });
            let replace_input = cx.new(|cx| {
                InputState::new(window, cx)
                    .context_menu(false)
                    .placeholder("替换为")
            });
            let query_sub = cx.subscribe_in(&input, window, |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let query_text = this.find_query_text(cx);
                    if let Some(find) = this.find.as_mut() {
                        find.query = query_text;
                        find.dirty = true;
                    }
                    cx.notify();
                }
            });
            let replace_sub = cx.subscribe_in(&replace_input, window, |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let replacement_text = this.find_replace_text(cx);
                    if let Some(find) = this.find.as_mut() {
                        find.replacement = replacement_text;
                    }
                    cx.notify();
                }
            });
            self.find = Some(FindState {
                open: true,
                replace_open: expand_replace,
                query: String::new(),
                replacement: String::new(),
                case_sensitive: false,
                input: input.clone(),
                replace_input: replace_input.clone(),
                matches: Vec::new(),
                current: None,
                generation: 0,
                dirty: false,
                scheduled: false,
                _subs: vec![query_sub, replace_sub],
            });
            let focus_target = if expand_replace {
                replace_input
            } else {
                input
            };
            window.defer(cx, move |window, cx| {
                focus_target.update(cx, |state, cx| state.focus(window, cx));
            });
        } else if let Some(find) = self.find.as_mut() {
            find.open = true;
            if expand_replace {
                find.replace_open = true;
            }
            let target = if expand_replace {
                find.replace_input.clone()
            } else {
                find.input.clone()
            };
            window.defer(cx, move |window, cx| {
                target.update(cx, |state, cx| state.focus(window, cx));
            });
            if find.dirty && !find.query.is_empty() {
                self.schedule_find_recompute(window, cx);
            }
        }
        cx.notify();
    }

    fn find_query_text(&self, cx: &App) -> String {
        self.find
            .as_ref()
            .map(|find| find.input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn find_replace_text(&self, cx: &App) -> String {
        self.find
            .as_ref()
            .map(|find| find.replace_input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    pub(crate) fn close_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.take() {
            let _ = find;
            self.clear_find_highlights(cx);
            self.restore_editor_focus(window, cx);
            cx.notify();
        }
    }

    fn restore_editor_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspace.active {
            let editor = self.workspace.doc(id).map(|doc| doc.editor.clone());
            if let Some(editor) = editor {
                window.defer(cx, move |window, cx| editor.focus(window, cx));
            }
        }
    }

    fn clear_find_highlights(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.active else {
            return;
        };
        if let Some(doc) = self.workspace.doc(id)
            && let Some(view) = doc.editor.markdown_view()
        {
            view.update(cx, |view, cx| view.set_find_highlights(Vec::new(), None, cx));
        }
    }

    /// 后台测试模式剪贴板拦截器：⌘C 复制选区、⌘X 剪切（复制后清空选区）、
    /// ⌘V 粘贴，全部走隔离剪贴板文件。返回 true 表示事件已消费——
    /// 无论是否编辑器聚焦都消费这三个组合键，保证系统剪贴板零接触。
    fn handle_bg_clip_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = &event.keystroke.modifiers;
        let cmd = if cx.platform_info().is_mac() {
            modifiers.platform
        } else {
            modifiers.control
        };
        // 只拦普通 ⌘C/⌘X/⌘V（⌘⇧C 等复制为…走动作路径，不受影响）。
        if !cmd || modifiers.shift || modifiers.alt || modifiers.function {
            return false;
        }
        match event.keystroke.key.as_str() {
            "c" => {
                if let Some(text) = self.active_selection_text(cx) {
                    bgtest::copy_text(&text, cx);
                }
                true
            }
            "x" => {
                if let Some(text) = self.active_selection_text(cx) {
                    bgtest::copy_text(&text, cx);
                    self.active_paste_text("", window, cx);
                }
                true
            }
            "v" => {
                if let Some(text) = bgtest::paste_text() {
                    self.active_paste_text(&text, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    /// 活动编辑器的选区文本（后台模式 ⌘C / ⌘X 用；无选区返回 None）。
    fn active_selection_text(&self, cx: &Context<Self>) -> Option<String> {
        let id = self.workspace.active?;
        self.workspace
            .doc(id)
            .and_then(|doc| doc.editor.selection_text(cx))
    }

    /// 活动编辑器里替换选区 / 插入文本（后台模式 ⌘V / ⌘X 用）。
    fn active_paste_text(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.active else {
            return;
        };
        if let Some(doc) = self.workspace.doc(id) {
            doc.editor.paste_text(text, window, cx);
        }
    }

    fn handle_find_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // 字数统计面板打开时 Esc 优先关闭。
        if self.word_count_panel && event.keystroke.key == "escape" {
            self.close_word_count_panel(window, cx);
            return true;
        }
        // 统一 ⌘F / ⌥⌘F / ⇧⌘F：在 kit 编辑器自带的搜索（源码模式 / 纯文本 / 活动块）
        // 接管之前先拦截，三种编辑器行为一致。
        let modifiers = &event.keystroke.modifiers;
        let key_lower = event.keystroke.key.to_ascii_lowercase();
        let cmd = if cx.platform_info().is_mac() {
            modifiers.platform
        } else {
            modifiers.control
        };
        if key_lower == "f" && cmd && !modifiers.function {
            if modifiers.alt {
                self.open_find_bar(true, window, cx);
                return true;
            }
            if modifiers.shift {
                self.open_search_panel(window, cx);
                return true;
            }
            if self.workspace.active_doc().is_some() {
                self.open_find_bar(false, window, cx);
                return true;
            }
            return false;
        }
        let Some(find) = self.find.as_ref() else {
            return false;
        };
        if !find.open {
            return false;
        }
        let modifiers = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if key == "escape" && !modifiers.platform && !modifiers.control && !modifiers.alt {
            self.close_find_bar(window, cx);
            return true;
        }
        let input_focused = find.input.read(cx).focus_handle(cx).is_focused(window);
        let replace_focused = find.replace_input.read(cx).focus_handle(cx).is_focused(window);
        if !input_focused && !replace_focused {
            return false;
        }
        if key == "enter" && !modifiers.platform && !modifiers.control && !modifiers.alt {
            if replace_focused {
                if modifiers.shift {
                    self.find_step(false, window, cx);
                } else {
                    self.replace_current(window, cx);
                }
            } else if modifiers.shift {
                self.find_step(false, window, cx);
            } else {
                self.find_step(true, window, cx);
            }
            return true;
        }
        if key == "g" && modifiers.platform {
            if modifiers.shift {
                self.find_step(false, window, cx);
            } else {
                self.find_step(true, window, cx);
            }
            return true;
        }
        false
    }

    fn schedule_find_recompute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.scheduled {
            return;
        }
        find.scheduled = true;
        find.generation = find.generation.wrapping_add(1);
        find.dirty = false;
        let generation = find.generation;
        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(70))
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let matches_generation = this
                    .find
                    .as_ref()
                    .is_some_and(|find| find.generation == generation);
                if !matches_generation {
                    return;
                }
                if let Some(find) = this.find.as_mut() {
                    find.scheduled = false;
                }
                if !this.find_is_open() {
                    return;
                }
                if this
                    .find
                    .as_ref()
                    .is_some_and(|find| find.dirty || find.query.is_empty() || !find.matches.is_empty() || true)
                {
                    this.recompute_find_matches(window, cx, true);
                }
            });
        })
        .detach();
    }

    fn pump_find_timers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needs = self
            .find
            .as_ref()
            .is_some_and(|find| find.open && (find.dirty || !find.scheduled && find.query.is_empty()));
        if needs {
            self.schedule_find_recompute(window, cx);
        }
    }

    fn recompute_find_matches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        auto_goto: bool,
    ) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let query = find.query.clone();
        let case = find.case_sensitive;
        let old_current = find.current;
        let query_focused = find.input.read(cx).focus_handle(cx).is_focused(window);
        let replace_focused = find.replace_input.read(cx).focus_handle(cx).is_focused(window);
        let mut matches = Vec::new();
        if !query.is_empty()
            && let Some(id) = self.workspace.active
            && let Some(doc) = self.workspace.doc(id)
        {
            if doc.editor.view_mode() == Some(ViewMode::Wysiwyg) {
                if let Some(view) = doc.editor.markdown_view() {
                    let found = view.read(cx).find_matches_for(&query, case);
                    matches = found
                        .into_iter()
                        .map(|(block_id, block_index, range)| FindMatch::Wysiwyg {
                            block_id,
                            block_index,
                            range,
                        })
                        .collect();
                }
            } else {
                let text = doc.editor.state().read(cx).value().to_string();
                matches = crate::editor::markdown_view::find_substring_ranges(&text, &query, case)
                    .into_iter()
                    .map(|range| FindMatch::Source { range })
                    .collect();
            }
        }
        let count = matches.len();
        let current = if count == 0 {
            None
        } else {
            Some(old_current.unwrap_or(0).min(count - 1))
        };
        if let Some(find) = self.find.as_mut() {
            find.matches = matches;
            find.current = current;
            find.dirty = false;
        }
        self.update_find_highlights(cx);
        if auto_goto
            && count > 0
            && (query_focused || replace_focused)
        {
            let index = current.unwrap_or(0);
            self.goto_match_index(index, window, cx);
            self.restore_find_focus(query_focused, replace_focused, window, cx);
        }
        cx.notify();
    }

    fn restore_find_focus(
        &mut self,
        query_focused: bool,
        replace_focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if replace_focused {
            let input = find.replace_input.clone();
            input.update(cx, |state, cx| state.focus(window, cx));
        } else if query_focused {
            let input = find.input.clone();
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn update_find_highlights(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let wysiwyg_matches: Vec<(BlockId, std::ops::Range<usize>)> = find
            .matches
            .iter()
            .filter_map(|item| match item {
                FindMatch::Wysiwyg { block_id, range, .. } => Some((*block_id, range.clone())),
                FindMatch::Source { .. } => None,
            })
            .collect();
        let current = find.current.and_then(|index| match find.matches.get(index) {
            Some(FindMatch::Wysiwyg { block_id, range, .. }) => Some((*block_id, range.clone())),
            _ => None,
        });
        let Some(id) = self.workspace.active else {
            return;
        };
        if let Some(doc) = self.workspace.doc(id)
            && let Some(view) = doc.editor.markdown_view()
        {
            view.update(cx, |view, cx| {
                view.set_find_highlights(wysiwyg_matches, current, cx);
            });
        }
    }

    fn goto_match_index(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let count = find.matches.len();
        if count == 0 {
            return;
        }
        let index = index % count;
        let target = find.matches[index].clone();
        let query = find.query.clone();
        if let Some(find) = self.find.as_mut() {
            find.current = Some(index);
        }
        self.update_find_highlights(cx);
        match target {
            FindMatch::Wysiwyg {
                block_id, range, ..
            } => {
                let Some(id) = self.workspace.active else {
                    return;
                };
                let Some(view) = self.workspace.doc(id).and_then(|doc| doc.editor.markdown_view())
                else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.reveal_find_match(block_id, range, &query, window, cx);
                });
            }
            FindMatch::Source { range } => {
                let Some(id) = self.workspace.active else {
                    return;
                };
                let Some(state) = self.workspace.doc(id).map(|doc| doc.editor.state().clone())
                else {
                    return;
                };
                state.update(cx, |editor, cx| {
                    editor.set_selected_range(range, cx);
                    editor.focus(window, cx);
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.open_find_bar(false, window, cx);
            return;
        }
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if find.query.is_empty() || find.matches.is_empty() {
            if find.dirty || find.query.is_empty() {
                self.schedule_find_recompute(window, cx);
            }
            return;
        }
        let query_focused = find.input.read(cx).focus_handle(cx).is_focused(window);
        let replace_focused = find.replace_input.read(cx).focus_handle(cx).is_focused(window);
        let current = find.current.unwrap_or(0) as isize;
        let count = find.matches.len() as isize;
        let next = if forward {
            (current + 1).rem_euclid(count)
        } else {
            (current - 1).rem_euclid(count)
        } as usize;
        self.goto_match_index(next, window, cx);
        self.restore_find_focus(query_focused, replace_focused, window, cx);
    }

    pub(crate) fn replace_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let Some(index) = find.current else {
            return;
        };
        let Some(target) = find.matches.get(index).cloned() else {
            return;
        };
        let replacement = find.replacement.clone();
        let query = find.query.clone();
        let query_focused = find.input.read(cx).focus_handle(cx).is_focused(window);
        let replace_focused = find.replace_input.read(cx).focus_handle(cx).is_focused(window);
        match target {
            FindMatch::Wysiwyg {
                block_id, range, ..
            } => {
                let Some(id) = self.workspace.active else {
                    return;
                };
                let Some(view) = self.workspace.doc(id).and_then(|doc| doc.editor.markdown_view())
                else {
                    return;
                };
                view.update(cx, |view, cx| {
                    // 定位失败（块已变化、范围处不再是查找词）时跳过替换，
                    // 否则会改写编辑框里恰好选中的内容。
                    if view.reveal_find_match(block_id, range, &query, window, cx) {
                        view.replace_current_selection(&replacement, window, cx);
                    }
                });
            }
            FindMatch::Source { range } => {
                let Some(id) = self.workspace.active else {
                    return;
                };
                let Some(state) = self.workspace.doc(id).map(|doc| doc.editor.state().clone())
                else {
                    return;
                };
                let replacement_for_edit = replacement.clone();
                state.update(cx, |editor, cx| {
                    editor.set_selected_range(range, cx);
                    editor.replace_text_in_range(None, &replacement_for_edit, window, cx);
                });
            }
        }
        self.recompute_find_matches(window, cx, true);
        self.restore_find_focus(query_focused, replace_focused, window, cx);
    }

    pub(crate) fn replace_all_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if find.matches.is_empty() {
            return;
        }
        let replacement = find.replacement.clone();
        let query_focused = find.input.read(cx).focus_handle(cx).is_focused(window);
        let replace_focused = find.replace_input.read(cx).focus_handle(cx).is_focused(window);
        let matches = find.matches.clone();
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        if doc.editor.view_mode() == Some(ViewMode::Wysiwyg) {
            if let Some(view) = doc.editor.markdown_view() {
                let edits: Vec<(BlockId, std::ops::Range<usize>)> = matches
                    .iter()
                    .filter_map(|item| match item {
                        FindMatch::Wysiwyg { block_id, range, .. } => {
                            Some((*block_id, range.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                view.update(cx, |view, cx| {
                    view.replace_all_visible(&edits, &replacement, window, cx);
                });
            }
        } else {
            let state = doc.editor.state().clone();
            let (text, ranges): (String, Vec<std::ops::Range<usize>>) = {
                let editor = state.read(cx);
                let text = editor.value().to_string();
                let ranges = matches
                    .iter()
                    .filter_map(|item| match item {
                        FindMatch::Source { range } => Some(range.clone()),
                        _ => None,
                    })
                    .collect();
                (text, ranges)
            };
            let mut new_text = text;
            for range in ranges.into_iter().rev() {
                if range.start <= range.end
                    && range.end <= new_text.len()
                    && new_text.is_char_boundary(range.start)
                    && new_text.is_char_boundary(range.end)
                {
                    new_text.replace_range(range, &replacement);
                }
            }
            state.update(cx, |editor, cx| {
                let len = editor.value().len();
                editor.set_selected_range(0..len, cx);
                editor.replace_text_in_range(None, &new_text, window, cx);
            });
        }
        self.recompute_find_matches(window, cx, true);
        self.restore_find_focus(query_focused, replace_focused, window, cx);
    }

    pub(crate) fn render_find_bar(
        &self,
        palette: &'static crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(find) = self.find.as_ref() else {
            return div().into_any_element();
        };
        if !find.open {
            return div().into_any_element();
        }
        let count_label = if find.query.is_empty() {
            String::new()
        } else if find.matches.is_empty() {
            "无匹配".to_string()
        } else {
            format!(
                "{} / {}",
                find.current.unwrap_or(0) + 1,
                find.matches.len()
            )
        };
        let icon_button = |id: &'static str,
                           label: &'static str,
                           active: bool,
                           palette: &'static crate::theme::Palette| {
            div()
                .id(id)
                .h(px(24.))
                .min_w(px(24.))
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(if active { palette.accent } else { palette.fg_secondary })
                .when(active, |this| this.bg(palette.selected_bg))
                .hover(|style| style.bg(palette.hover_bg))
                .child(label)
        };
        let find_input = Input::new(&find.input)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .h(px(26.))
            .w(px(190.));
        let current_match_label = div()
            .min_w(px(48.))
            .text_size(px(12.))
            .text_color(palette.fg_muted)
            .child(count_label);
        let row1 = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(find_input)
            .child(current_match_label)
            .child(
                icon_button("find-prev", "↑", false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.find_step(false, window, cx);
                    },
                )),
            )
            .child(
                icon_button("find-next", "↓", false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.find_step(true, window, cx);
                    },
                )),
            )
            .child(
                icon_button("find-case", "Aa", find.case_sensitive, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        if let Some(find) = this.find.as_mut() {
                            find.case_sensitive = !find.case_sensitive;
                            find.dirty = true;
                        }
                        this.schedule_find_recompute(window, cx);
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_button("find-close", "×", false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.close_find_bar(window, cx);
                    },
                )),
            );
        let mut panel = div()
            .id("find-bar")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .top(px(8.))
            .right(px(16.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(6.))
            .border(px(1.))
            .border_color(palette.border)
            .bg(palette.elevated)
            .child(row1);
        if find.replace_open {
            let replace_input = Input::new(&find.replace_input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .h(px(26.))
                .w(px(190.));
            let action_button = |id: &'static str, label: &'static str, palette: &'static crate::theme::Palette| {
                div()
                    .id(id)
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(palette.fg_secondary)
                    .hover(|style| style.bg(palette.hover_bg))
                    .child(label)
            };
            let row2 = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(replace_input)
                .child(
                    action_button("find-replace-one", "替换", palette).on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.replace_current(window, cx);
                        },
                    )),
                )
                .child(
                    action_button("find-replace-all", "全部替换", palette).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.replace_all_matches(window, cx);
                        }),
                    ),
                );
            panel = panel.child(row2);
        }
        panel.into_any_element()
    }

    /// 字数统计面板：状态栏右上方的小浮层，Esc 或点击外部关闭。
    pub(crate) fn render_word_count_panel(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stats: DocStats = self
            .workspace
            .active_doc()
            .map(|doc| doc.editor.document_stats(cx))
            .unwrap_or_default();
        let minutes = stats.words.div_ceil(300).max(1);
        let read_time = if minutes == 1 {
            "约 1 分钟".to_string()
        } else {
            format!("约 {minutes} 分钟")
        };
        let rows: Vec<(&'static str, String)> = vec![
            ("字数", stats.words.to_string()),
            ("字符数（不含空格）", stats.chars_no_space.to_string()),
            ("字符数（含空格）", stats.chars_with_space.to_string()),
            ("行数", stats.lines.to_string()),
            ("段落数", stats.paragraphs.to_string()),
            ("预计阅读时间", read_time),
        ];
        let list = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(rows.into_iter().map(|(label, value)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(24.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(palette.fg_secondary)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_family(crate::shell::mono_family())
                            .text_color(palette.fg)
                            .child(value),
                    )
            }));
        div()
            .id("word-count-overlay")
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("word-count-backdrop")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_word_count_panel(window, cx);
                    })),
            )
            .child(
                div()
                    .id("word-count-panel")
                    .occlude()
                    .absolute()
                    .bottom(px(STATUS_BAR_HEIGHT + DIVIDER + 4.))
                    .right(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_SM))
                    .p(px(10.))
                    .bg(palette.elevated)
                    .border(px(DIVIDER))
                    .border_color(palette.border)
                    .rounded(px(6.))
                    .min_w(px(220.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(list),
            )
            .into_any_element()
    }

    /// 图片菜单：选择本地图片 → 复制到文档目录 `assets/` → 插入 Markdown。
    pub(crate) fn prompt_insert_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("插入图片".into()),
        });
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = receiver.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        match this.copy_image_to_assets(&path, cx) {
                            Ok((rel_path, alt)) => {
                                this.insert_image_into_active(&alt, &rel_path, window, cx);
                            }
                            Err(err) => window.push_notification(
                                Notification::error(format!("插入图片失败：{err}")).title("图像"),
                                cx,
                            ),
                        }
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => window.push_notification(
                    Notification::error(format!("无法打开图片选择器：{err}")).title("图像"),
                    cx,
                ),
                Err(_) => {}
            });
        })
        .detach();
    }

    /// 从剪贴板读取图片并存盘（目录与插入图片统一走 `reserve_image_target`）后插入。
    /// 后台测试模式：从隔离剪贴板文件同目录下的 PNG 读取，不碰系统剪贴板。
    pub(crate) fn paste_image_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bytes = if bgtest::enabled() {
            match bgtest::paste_image() {
                Some(bytes) => bytes,
                None => {
                    window.push_notification(Notification::info("剪贴板里没有图片").title("图像"), cx);
                    return;
                }
            }
        } else {
            let Some(item) = cx.read_from_clipboard() else {
                window.push_notification(Notification::info("剪贴板里没有图片").title("图像"), cx);
                return;
            };
            match item.entries.iter().find_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image.bytes.clone()),
                _ => None,
            }) {
                Some(bytes) => bytes,
                None => {
                    window.push_notification(Notification::info("剪贴板里没有图片").title("图像"), cx);
                    return;
                }
            }
        };
        let stamp = clipboard_timestamp();
        let name = format!("image-{stamp}.png");
        let written = self.reserve_image_target(&name, cx).and_then(|(target, rel_path)| {
            let decoded = image::load_from_memory(&bytes);
            let result = match decoded {
                Ok(dynamic) => dynamic
                    .save_with_format(&target, image::ImageFormat::Png)
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            result.map(|()| (rel_path, stamp.clone()))
        });
        match written {
            Ok((rel_path, alt)) => {
                self.insert_image_into_active(&alt, &rel_path, window, cx);
            }
            Err(err) => window.push_notification(
                Notification::error(format!("保存剪贴板图片失败：{err}")).title("图像"),
                cx,
            ),
        }
    }

    fn active_doc_base_dir(&self) -> PathBuf {
        let doc = self.workspace.active_doc();
        doc.and_then(|doc| doc.path.as_ref().and_then(|p| p.parent().map(|p| p.to_path_buf())))
            .or_else(|| self.workspace.root.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    /// 解析图片落盘目录与文件名（重名加序号），返回 (完整路径, Markdown 相对路径)。
    /// 目录按设置 `image_folder`（`${filename}` / `${date}`，相对文档目录）；
    /// 未命名文档或无法解析时退回现有行为 `base_dir/assets`。
    fn reserve_image_target(&self, file_name: &str, cx: &App) -> Result<(PathBuf, String), String> {
        let doc = self.workspace.active_doc();
        let doc_dir = doc
            .and_then(|doc| doc.path.as_ref())
            .and_then(|path| path.parent().map(Path::to_path_buf));
        let doc_stem = doc
            .and_then(|doc| doc.path.as_ref())
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned());
        let target_dir = images::resolve_image_dir(
            cx.global::<AppState>().settings.image_folder.as_deref(),
            doc_stem.as_deref(),
            doc_dir.as_deref(),
        )
        .unwrap_or_else(|| self.active_doc_base_dir().join("assets"));
        std::fs::create_dir_all(&target_dir).map_err(|err| err.to_string())?;
        let source = Path::new(file_name);
        let stem = source
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.to_string());
        let ext = source
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy()))
            .unwrap_or_default();
        let mut target_name = file_name.to_string();
        let mut counter = 1usize;
        while target_dir.join(&target_name).exists() {
            target_name = format!("{stem}-{counter}{ext}");
            counter += 1;
        }
        let full = target_dir.join(&target_name);
        // Markdown 里写相对路径（正斜杠）；退回行为与旧版一致：`assets/<名称>`。
        let rel = doc_dir
            .as_deref()
            .map(|dir| images::relative_display_path(dir, &full))
            .unwrap_or_else(|| format!("assets/{target_name}"));
        Ok((full, rel))
    }

    /// 把本地图片复制到目标目录（保留文件名，重名加序号）；所有复制图片的入口统一走这里。
    fn copy_image_to_assets(&self, source: &Path, cx: &App) -> Result<(String, String), String> {
        let file_name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| "无效的图片文件名".to_string())?;
        let (target, rel_path) = self.reserve_image_target(&file_name, cx)?;
        std::fs::copy(source, &target).map_err(|err| err.to_string())?;
        let stem = Path::new(&file_name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.clone());
        Ok((rel_path, stem))
    }

    fn insert_image_into_active(
        &mut self,
        alt: &str,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let mut editor = doc.editor.clone();
        if editor.insert_image(alt, rel_path, window, cx) {
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    /// 导出当前文档为完整 HTML（内嵌当前主题 CSS）；默认保存在文档同目录。
    pub(crate) fn export_active_html(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let title = doc.title();
        let markdown = doc.editor.text(cx);
        let directory = doc
            .path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace.root.clone())
            .or_else(dirs::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = match &doc.path {
            Some(path) => {
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| title.clone());
                format!("{stem}.html")
            }
            None => format!("{title}.html"),
        };

        // 测试钩子（仅 debug 构建）：直接写到指定路径，跳过系统保存面板。
        if cfg!(debug_assertions)
            && let Ok(path) = std::env::var("PD_EDITOR_TEST_EXPORT_PATH")
        {
            self.write_export_html(PathBuf::from(path), markdown, title, window, cx);
            return;
        }

        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = receiver.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(path))) => {
                    this.write_export_html(normalize_path(&path), markdown.clone(), title.clone(), window, cx);
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => window.push_notification(
                    Notification::error(format!("无法打开保存对话框：{err}")),
                    cx,
                ),
                Err(_) => {}
            });
        })
        .detach();
    }

    fn write_export_html(
        &mut self,
        path: PathBuf,
        markdown: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let palette = *theme::palette(cx);
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            // 公式块先转成内联 SVG（自包含 HTML）；转换不可用时保留源码。
            let color_hex = export::css_color(palette.prose);
            let markdown = crate::markdown::math::markdown_with_math_svg(
                &markdown,
                crate::shell::z(crate::shell::MARKDOWN_PROSE_FONT_SIZE),
                &color_hex,
                cx,
            )
            .await;
            let html = cx
                .background_spawn(async move {
                    export::html_document(&title, &markdown, &palette)
                })
                .await;
            let write_path = path.clone();
            let result = cx
                .background_spawn(async move {
                    std::fs::write(&write_path, html).map_err(|err| err.to_string())
                })
                .await;
            let _ = this.update_in(cx, |_this, window, cx| {
                if let Err(err) = result {
                    window.push_notification(
                        Notification::error(format!("导出 HTML 失败：{err}")).title("导出"),
                        cx,
                    );
                } else {
                    window.push_notification(
                        Notification::info(format!("已导出 HTML：{}", path.display())).title("导出"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// 导出当前文档为 PDF（仅 macOS）：系统 WebKit 离屏渲染导出 HTML 后按 A4 分页落盘。
    /// 编辑器状态不受影响；进行中时忽略再次触发。
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn export_active_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notify_macos_only(window, cx);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn export_active_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pdf_busy {
            return;
        }
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let title = doc.title();
        let markdown = doc.editor.text(cx);
        let directory = doc
            .path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace.root.clone())
            .or_else(dirs::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = match &doc.path {
            Some(path) => {
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| title.clone());
                format!("{stem}.pdf")
            }
            None => format!("{title}.pdf"),
        };

        // 测试钩子（仅 debug 构建）：直接写到指定路径，跳过系统保存面板。
        let test_path = if cfg!(debug_assertions) {
            std::env::var("PD_EDITOR_TEST_EXPORT_PDF")
                .ok()
                .map(PathBuf::from)
        } else {
            None
        };

        self.pdf_busy = true;
        window.push_notification(Notification::info("正在导出 PDF…").title("导出"), cx);
        cx.notify();

        // 系统保存面板的 receiver 必须在 Context 上创建（面板关闭后才有结果）。
        let save_receiver = test_path.is_none().then(|| {
            cx.prompt_for_new_path(&directory, Some(&suggested))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let out_path = match (test_path, save_receiver) {
                (Some(path), _) => path,
                (None, Some(receiver)) => match receiver.await {
                    Ok(Ok(Some(path))) => normalize_path(&path),
                    _ => {
                        let _ = weak.update(cx, |this, _cx| this.pdf_busy = false);
                        return;
                    }
                },
                (None, None) => return,
            };
            // 打印不适合深色底：固定用浅色模式选中主题的调色板。
            let print_palette = weak.update(cx, |_, cx| {
                crate::theme::palette_for_mode(cx, false)
            }).ok();
            let Some(print_palette) = print_palette else {
                return;
            };
            let markdown = crate::markdown::math::markdown_with_math_svg(
                &markdown,
                crate::shell::z(crate::shell::MARKDOWN_PROSE_FONT_SIZE),
                &export::css_color(print_palette.prose),
                cx,
            )
            .await;
            let html = cx
                .background_spawn(async move {
                    export::html_document(&title, &markdown, print_palette)
                })
                .await;
            // WebKit 是主线程 API：start / poll / finish 都在前台任务里分段执行，
            // poll 之间让出事件循环，界面保持响应、光标与撤销栈不变。
            let mut job = match export::pdf::WebRenderSession::start(&html, Some(&directory)) {
                Ok(job) => job,
                Err(err) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.pdf_busy = false;
                        window.push_notification(
                            Notification::error(format!("导出 PDF 失败：{err}")).title("导出"),
                            cx,
                        );
                    });
                    return;
                }
            };
            while !job.poll() {
                cx.background_executor()
                    .timer(export::pdf::POLL_INTERVAL)
                    .await;
            }
            let result = job.finish_pdf(&out_path);
            let _ = weak.update_in(cx, |this, window, cx| {
                this.pdf_busy = false;
                match result {
                    Ok(()) => {
                        window.push_notification(
                            Notification::info(format!("已导出 PDF：{}", out_path.display()))
                                .title("导出"),
                            cx,
                        );
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("导出 PDF 失败：{err}")).title("导出"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// ⌘P 打印当前文档（仅 macOS）：与导出 PDF 同一 WebKit 渲染管线，
    /// 构造 NSPrintOperation 弹出系统打印面板（打印机 / 份数 / 页面范围 / 存储为 PDF）。
    /// 测试钩子（PD_EDITOR_TEST_PRINT_PATH）走同一构造，只是不显示面板、保存到指定路径。
    /// 进行中时忽略再次触发；编辑器状态不受影响。
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn print_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notify_macos_only(window, cx);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn print_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.print_busy {
            return;
        }
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let title = doc.title();
        let markdown = doc.editor.text(cx);
        let directory = doc
            .path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace.root.clone())
            .or_else(dirs::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        // 测试钩子（仅 debug 构建）：同一渲染与打印操作构造，保存任务直接落盘。
        let test_path = if cfg!(debug_assertions) {
            std::env::var("PD_EDITOR_TEST_PRINT_PATH")
                .ok()
                .map(PathBuf::from)
        } else {
            None
        };

        self.print_busy = true;
        window.push_notification(Notification::info("正在准备打印…").title("打印"), cx);
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            // 打印不适合深色底：固定用浅色模式选中主题的调色板。
            let print_palette = weak.update(cx, |_, cx| {
                crate::theme::palette_for_mode(cx, false)
            }).ok();
            let Some(print_palette) = print_palette else {
                return;
            };
            let markdown = crate::markdown::math::markdown_with_math_svg(
                &markdown,
                crate::shell::z(crate::shell::MARKDOWN_PROSE_FONT_SIZE),
                &export::css_color(print_palette.prose),
                cx,
            )
            .await;
            let html = cx
                .background_spawn(async move {
                    export::html_document(&title, &markdown, print_palette)
                })
                .await;
            let mut job = match export::pdf::WebRenderSession::start(&html, Some(&directory)) {
                Ok(job) => job,
                Err(err) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.print_busy = false;
                        window.push_notification(
                            Notification::error(format!("打印失败：{err}")).title("打印"),
                            cx,
                        );
                    });
                    return;
                }
            };
            while !job.poll() {
                cx.background_executor()
                    .timer(export::pdf::POLL_INTERVAL)
                    .await;
            }
            let result = match &test_path {
                Some(path) => job.finish_pdf(path),
                None => job.run_print(),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                this.print_busy = false;
                match result {
                    Ok(()) => {
                        // 真实打印：面板交互完成（成功或取消）不打扰；测试钩子报告落盘位置。
                        if let Some(path) = &test_path {
                            window.push_notification(
                                Notification::info(format!("打印输出已保存：{}", path.display()))
                                    .title("打印"),
                                cx,
                            );
                        }
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("打印失败：{err}")).title("打印"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 导出当前文档为图片（仅 macOS）：与导出 PDF 同一渲染，输出 2 倍像素不透明白底 PNG；
    /// 总高超过单张上限（16384 输出像素）时按块边界拆成多张。进行中时忽略再次触发，
    /// 编辑器光标与撤销栈不受影响。
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn export_active_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notify_macos_only(window, cx);
    }

    /// 非 mac 平台上触发 macOS 专有功能（导出 PDF / 图片、打印）时的统一提示。
    /// 菜单项已置灰，这条提示覆盖快捷键等仍可触发的路径。
    #[cfg(not(target_os = "macos"))]
    fn notify_macos_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(
            Notification::info("该功能目前仅在 macOS 上提供").title("暂不支持"),
            cx,
        );
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn export_active_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_image_busy {
            return;
        }
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let title = doc.title();
        let markdown = doc.editor.text(cx);
        let directory = doc
            .path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace.root.clone())
            .or_else(dirs::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = match &doc.path {
            Some(path) => {
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| title.clone());
                format!("{stem}.png")
            }
            None => format!("{title}.png"),
        };

        // 测试钩子（仅 debug 构建）：直接写到指定路径，跳过系统保存面板。
        let test_path = if cfg!(debug_assertions) {
            std::env::var("PD_EDITOR_TEST_EXPORT_IMAGE_PATH")
                .ok()
                .map(PathBuf::from)
        } else {
            None
        };

        self.export_image_busy = true;
        window.push_notification(Notification::info("正在导出图片…").title("导出"), cx);
        cx.notify();

        // 系统保存面板的 receiver 必须在 Context 上创建（面板关闭后才有结果）。
        let save_receiver = test_path.is_none().then(|| {
            cx.prompt_for_new_path(&directory, Some(&suggested))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let out_path = match (test_path, save_receiver) {
                (Some(path), _) => path,
                (None, Some(receiver)) => match receiver.await {
                    Ok(Ok(Some(path))) => normalize_path(&path),
                    _ => {
                        let _ = weak.update(cx, |this, _cx| this.export_image_busy = false);
                        return;
                    }
                },
                (None, None) => return,
            };
            // 图片底色固定：浅色模式选中主题的调色板（与导出 PDF 一致）。
            let image_palette = weak.update(cx, |_, cx| {
                crate::theme::palette_for_mode(cx, false)
            }).ok();
            let Some(image_palette) = image_palette else {
                return;
            };
            let markdown = crate::markdown::math::markdown_with_math_svg(
                &markdown,
                crate::shell::z(crate::shell::MARKDOWN_PROSE_FONT_SIZE),
                &export::css_color(image_palette.prose),
                cx,
            )
            .await;
            let html = cx
                .background_spawn(async move {
                    export::html_document_for_image(&title, &markdown, image_palette)
                })
                .await;
            let mut job = match export::pdf::WebRenderSession::start(&html, Some(&directory)) {
                Ok(job) => job,
                Err(err) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.export_image_busy = false;
                        window.push_notification(
                            Notification::error(format!("导出图片失败：{err}")).title("导出"),
                            cx,
                        );
                    });
                    return;
                }
            };
            while !job.poll() {
                cx.background_executor()
                    .timer(export::pdf::POLL_INTERVAL)
                    .await;
            }
            // 主线程：测量（长文档若被滚动条挤占宽度，先拉高视口重新排版再测）；
            // 计划 / 栅格化在主线程，压平与写盘是纯 Rust，放后台，界面保持响应。
            let mut metrics = match export::image::measure_page(job.webview()) {
                Ok(metrics) => metrics,
                Err(err) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.export_image_busy = false;
                        window.push_notification(
                            Notification::error(format!("导出图片失败：{err}")).title("导出"),
                            cx,
                        );
                    });
                    return;
                }
            };
            if (metrics.width - export::pdf::CONTENT_WIDTH).abs() > 1.0 {
                export::image::disable_scrolling(job.webview());
            }
            // 离屏 WebView 的分块绘制缓存可能停留在旧排版（图片高度陆续应用前），
            // 且「测量布局」与「实际绘制」可能不同步：把视口拉到整篇高、强制完整
            // 重绘，再反复「重绘 → 测量」直到连续两次一致（布局稳定），
            // 否则分段切点会跟实际画出的内容对不上（尾段内容丢失或错位）。
            let mut last = metrics;
            let mut settled = None;
            for _ in 0..30 {
                export::image::expand_viewport_to(job.webview(), last.height + 2.0);
                export::image::force_display(job.webview());
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                match export::image::measure_page(job.webview()) {
                    Ok(cur) => {
                        if cur == last && cur.stable {
                            settled = Some(cur);
                            break;
                        }
                        last = cur;
                    }
                    Err(err) => {
                        let _ = weak.update_in(cx, |this, window, cx| {
                            this.export_image_busy = false;
                            window.push_notification(
                                Notification::error(format!("导出图片失败：{err}")).title("导出"),
                                cx,
                            );
                        });
                        return;
                    }
                }
            }
            metrics = settled.unwrap_or(last);
            let rendered = export::image::render_pngs(job, &out_path, &metrics);
            let result = match rendered {
                Ok(rendered) => cx.background_spawn(async move { export::image::write_opaque_pngs(rendered) }).await,
                Err(err) => Err(err),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                this.export_image_busy = false;
                match result {
                    Ok(1) => {
                        window.push_notification(
                            Notification::info(format!("已导出图片：{}", out_path.display()))
                                .title("导出"),
                            cx,
                        );
                    }
                    Ok(n) => {
                        window.push_notification(
                            Notification::info(format!("已导出 {n} 张图片：{}", out_path.display()))
                                .title("导出"),
                            cx,
                        );
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("导出图片失败：{err}")).title("导出"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- pandoc 导出 / 自定义导出命令 / 导入 ----

    /// 弹出说明 / 错误对话框（沿用关于对话框样式）。
    fn show_message_dialog(
        &self,
        id: &'static str,
        title: String,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.open_dialog(cx, move |dialog, _, cx| {
            let palette = theme::palette(cx);
            dialog
                .title(title.clone())
                .bg(palette.elevated)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_SM))
                        .max_w(px(420.))
                        .text_color(palette.fg_secondary)
                        .child(message.clone()),
                )
                .footer(DialogFooter::new().child(
                    Button::new(id)
                        .primary()
                        .label("好的")
                        .on_click(|_, window, cx| {
                            window.close_dialog(cx);
                        }),
                ))
        });
    }

    /// 取 pandoc 探测结果；还没探测过时同步兜底探测一次（结果缓存）。
    fn ensure_pandoc_info(&mut self, cx: &mut App) -> Option<pandoc::PandocInfo> {
        let global = cx.global_mut::<AppState>();
        if !global.pandoc_checked {
            global.pandoc_info = pandoc::detect();
            global.pandoc_checked = true;
        }
        global.pandoc_info.clone()
    }

    /// 偏好设置「重新检测」：清缓存后后台重探。
    fn redetect_pandoc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let global = cx.global_mut::<AppState>();
        global.pandoc_info = None;
        global.pandoc_checked = false;
        cx.notify();
        let weak = cx.entity().downgrade();
        cx.spawn_in(window, async move |_, cx| {
            let info = cx
                .background_spawn(async move { pandoc::detect() })
                .await;
            let _ = weak.update(cx, |_this, cx| {
                let global = cx.global_mut::<AppState>();
                global.pandoc_info = info;
                global.pandoc_checked = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// 导出活动文档为 pandoc 支持的格式：存储面板 → 后台 pandoc（stdin 传源码，
    /// 工作目录 = 文档所在目录）→ 成功状态栏通知 / 失败错误对话框。
    /// 进行中忽略重复触发；编辑器状态不受影响。
    fn export_active_pandoc(
        &mut self,
        format: PandocFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pandoc_busy {
            return;
        }
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(info) = self.ensure_pandoc_info(cx) else {
            self.show_message_dialog(
                "pandoc-missing-export",
                "需要 pandoc".into(),
                "导出此格式需要 pandoc。请先安装：brew install pandoc".into(),
                window,
                cx,
            );
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let label = format.display();
        let markdown = doc.editor.text(cx);
        let directory = self.active_doc_base_dir();
        let suggested = match doc.path.as_ref() {
            Some(path) => match path.file_stem() {
                Some(stem) => format!("{}.{}", stem.to_string_lossy(), format.ext()),
                None => format!("{}.{}", doc.title(), format.ext()),
            },
            None => format!("{}.{}", doc.title(), format.ext()),
        };

        // 测试钩子（仅 debug 构建）：直接写到指定路径，跳过系统保存面板。
        let test_path = if cfg!(debug_assertions) {
            std::env::var("PD_EDITOR_TEST_EXPORT_PANDOC")
                .ok()
                .map(PathBuf::from)
        } else {
            None
        };

        self.pandoc_busy = true;
        window.push_notification(Notification::info(format!("正在导出 {label}…")).title("导出"), cx);
        cx.notify();

        // 系统保存面板的 receiver 必须在 Context 上创建（面板关闭后才有结果）。
        let save_receiver = test_path
            .is_none()
            .then(|| cx.prompt_for_new_path(&directory, Some(&suggested)));
        cx.spawn_in(window, async move |weak, cx| {
            let out_path = match (test_path, save_receiver) {
                (Some(path), _) => path,
                (None, Some(receiver)) => match receiver.await {
                    Ok(Ok(Some(path))) => normalize_path(&path),
                    _ => {
                        let _ = weak.update(cx, |this, _cx| this.pandoc_busy = false);
                        return;
                    }
                },
                (None, None) => return,
            };
            let out_path_message = out_path.display().to_string();
            let result = cx
                .background_spawn(async move {
                    pandoc::run_export(&info, format, &out_path, &markdown, Some(&directory))
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.pandoc_busy = false;
                match result {
                    Ok(()) => {
                        window.push_notification(
                            Notification::info(format!("已导出 {label}：{out_path_message}"))
                                .title("导出"),
                            cx,
                        );
                    }
                    Err(err) => {
                        this.show_message_dialog(
                            "pandoc-export-error",
                            format!("导出 {label} 失败"),
                            err,
                            window,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 运行一条自定义导出命令：存储面板（按 ext 补全扩展名）→ 占位符替换 →
    /// `/bin/sh -c` 后台执行（stdin 传源码，工作目录 = 文档所在目录或主目录）。
    fn run_custom_export(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pandoc_busy {
            return;
        }
        let Some(entry) = cx.global::<AppState>().settings.custom_exports.get(index).cloned() else {
            return;
        };
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let markdown = doc.editor.text(cx);
        let doc_dir = doc.path.as_ref().and_then(|path| path.parent().map(Path::to_path_buf));
        let filename = match doc.path.as_ref().and_then(|path| path.file_stem()) {
            Some(stem) => stem.to_string_lossy().into_owned(),
            None => doc.title(),
        };
        let cwd = doc_dir
            .clone()
            .or_else(dirs::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let directory = doc_dir
            .clone()
            .or_else(|| self.workspace.root.clone())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested_stem = match doc.path.as_ref().and_then(|path| path.file_stem()) {
            Some(stem) => stem.to_string_lossy().into_owned(),
            None => doc.title(),
        };

        // 测试钩子（仅 debug 构建）：直接写到指定路径，跳过系统保存面板。
        let test_path = if cfg!(debug_assertions) {
            std::env::var("PD_EDITOR_TEST_CUSTOM_EXPORT_PATH")
                .ok()
                .map(PathBuf::from)
        } else {
            None
        };

        self.pandoc_busy = true;
        window.push_notification(
            Notification::info(format!("正在运行自定义导出：{}…", entry.name)).title("导出"),
            cx,
        );
        cx.notify();

        let save_receiver = test_path.is_none().then(|| {
            let suggested = pandoc::ensure_ext(
                PathBuf::from(format!(
                    "{}/{}",
                    directory.display(),
                    suggested_stem
                )),
                &entry.ext,
            );
            let suggested = suggested
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| suggested_stem.clone());
            cx.prompt_for_new_path(&directory, Some(&suggested))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let out_path = match (test_path, save_receiver) {
                (Some(path), _) => path,
                (None, Some(receiver)) => match receiver.await {
                    Ok(Ok(Some(path))) => normalize_path(&path),
                    _ => {
                        let _ = weak.update(cx, |this, _cx| this.pandoc_busy = false);
                        return;
                    }
                },
                (None, None) => return,
            };
            let out_path = pandoc::ensure_ext(out_path, &entry.ext);
            let command = pandoc::substitute_placeholders(
                &entry.command,
                Some(&out_path),
                &filename,
                doc_dir.as_deref(),
            );
            let name = entry.name.clone();
            let result = cx
                .background_spawn(async move {
                    pandoc::run_custom_command(&command, Some(&cwd), &markdown)
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.pandoc_busy = false;
                match result {
                    Ok(()) => {
                        window.push_notification(
                            Notification::info(format!(
                                "已导出 {name}：{}",
                                out_path.display()
                            ))
                            .title("导出"),
                            cx,
                        );
                    }
                    Err(err) => {
                        this.show_message_dialog(
                            "custom-export-error",
                            format!("自定义导出失败：{name}"),
                            err,
                            window,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 「文件 › 导入」：未装 pandoc 弹说明对话框；否则打开文件面板，
    /// 按所选文件扩展名推断格式（面板过滤设不了就选后再判断）。
    fn import_from_pandoc(
        &mut self,
        kind: ImportKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self.ensure_pandoc_info(cx) else {
            self.show_message_dialog(
                "pandoc-missing-import",
                "需要 pandoc".into(),
                "导入此格式需要 pandoc。请先安装：brew install pandoc".into(),
                window,
                cx,
            );
            return;
        };
        // 面板过滤设不了扩展名：直接打开文件面板，按所选文件扩展名判断。
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format!("从 {} 导入", kind.display()).into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = receiver.await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(mut paths))) => {
                    if let Some(path) = paths.pop() {
                        this.perform_import(info, kind, normalize_path(&path), window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    window.push_notification(
                        Notification::error(format!("无法打开文件选择器：{err}")),
                        cx,
                    );
                }
                Err(_) => {}
            });
        })
        .detach();
    }

    /// 导入测试钩子：直接导入 `PD_EDITOR_TEST_IMPORT_PATH` 指定的文件。
    fn import_from_test_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = match std::env::var("PD_EDITOR_TEST_IMPORT_PATH") {
            Ok(path) => PathBuf::from(path),
            Err(_) => return,
        };
        let Some(kind) = ImportKind::from_path(&path) else {
            self.show_message_dialog(
                "import-format-error",
                "无法导入".into(),
                format!(
                    "无法识别的导入格式：{}",
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or("（无扩展名）")
                ),
                window,
                cx,
            );
            return;
        };
        let Some(info) = self.ensure_pandoc_info(cx) else {
            self.show_message_dialog(
                "pandoc-missing-import",
                "需要 pandoc".into(),
                "导入此格式需要 pandoc。请先安装：brew install pandoc".into(),
                window,
                cx,
            );
            return;
        };
        self.perform_import(info, kind, path, window, cx);
    }

    /// 执行导入：后台 pandoc 转成 GFM（媒体解到设置目录下的临时目录），
    /// 结果作为新的未命名文档打开，原文件不动。
    fn perform_import(
        &mut self,
        info: pandoc::PandocInfo,
        kind: ImportKind,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = kind.display();
        let source_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let source_stem = source_stem(&path);
        // 媒体基准目录：<设置目录>/import-media/<时间戳>/（pandoc 的工作目录，
        // --extract-media=. 会把媒体解到这里并把引用写成相对路径）。
        let media_base = crate::settings::data_dir().map(|dir| {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis())
                .unwrap_or(0);
            dir.join("import-media").join(format!("{stamp}-{}", std::process::id()))
        });
        window.push_notification(
            Notification::info(format!("正在从 {label} 导入…")).title("导入"),
            cx,
        );
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    pandoc::run_import(&info, kind, &path, media_base.as_deref())
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(outcome) => {
                    let untitled_name = format!("{}.md", source_stem);
                    this.insert_imported_doc(
                        outcome.markdown,
                        untitled_name,
                        outcome.media_dir,
                        window,
                        cx,
                    );
                    window.push_notification(
                        Notification::info(format!("已从 {label} 导入：{source_name}"))
                            .title("导入"),
                        cx,
                    );
                }
                Err(err) => {
                    this.show_message_dialog(
                        "import-error",
                        format!("导入失败：{source_name}"),
                        err,
                        window,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// 把导入结果作为新的未命名文档插入（未保存状态，标签名 `<源文件名>.md`）。
    fn insert_imported_doc(
        &mut self,
        markdown: String,
        untitled_name: String,
        media_dir: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let editor_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("markdown")
                .line_number(true)
                .folding(true)
                .soft_wrap(false)
                .context_menu(false)
                .default_value(markdown.clone())
        });
        // 文档目录指向媒体基准目录：另存之前 `media/…` 的相对引用就能预览。
        let view = cx.new(|cx| MarkdownView::new(&markdown, media_dir.clone(), cx));
        let editor = EditorHandle::markdown(view, editor_state.clone());
        let id = self.workspace.alloc_doc_id();
        self.subscribe_editor(id, &editor_state, cx);
        if let Some(view) = editor.markdown_view() {
            self.subscribe_markdown_view(id, &view, cx);
        }
        self.workspace.docs.push(OpenDoc {
            id,
            path: None,
            kind: DocKind::Markdown,
            dirty: !markdown.is_empty(),
            line_endings: LineEndings::Lf,
            editor,
            saved_text: String::new(),
            word_count: document::count_words(&markdown),
            untitled_name: Some(untitled_name),
            import_media: media_dir,
        });
        self.activate_new_doc(id, window, cx);
        self.refresh_menus(window, cx);
        id
    }

    /// 首次另存为导入文档时调用：把 `media/` 移到 `<保存目录>/<文档名>.assets/`
    /// 并重写文档里的相对引用。移动失败时保留临时目录并提示（链接仍可预览）。
    fn relocate_import_media(
        &mut self,
        id: u64,
        new_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let Some(media_dir) = doc.import_media.clone() else {
            return;
        };
        let stem = new_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "导入文档".to_string());
        let save_dir = new_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let text = doc.editor.text(cx);
        match pandoc::move_import_media(&media_dir, &save_dir, &stem) {
            Ok(()) => {
                let prefix = format!("{stem}.assets");
                let new_text = pandoc::rewrite_media_links(&text, &prefix);
                if let Some(doc) = self.workspace.doc_mut(id) {
                    doc.import_media = None;
                    doc.editor.reset_text(new_text, window, cx);
                }
            }
            Err(err) => {
                // 保留临时目录与 import_media 标记：下次另存为会再试一次。
                window.push_notification(
                    Notification::error(format!(
                        "导入的图片媒体移动失败：{err}。文档仍引用临时目录中的图片。"
                    ))
                    .title("导入"),
                    cx,
                );
            }
        }
    }

    // ---- 偏好设置「导出」页 ----

    fn prefs_add_custom_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prefs) = self.prefs.as_ref() else {
            return;
        };
        let name = prefs
            .custom_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let ext = prefs
            .custom_ext_input
            .read(cx)
            .value()
            .trim()
            .trim_start_matches('.')
            .to_string();
        let command = prefs
            .custom_command_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() || command.is_empty() {
            return;
        }
        if cx.global::<AppState>().settings.custom_exports.len() >= crate::settings::CUSTOM_EXPORT_LIMIT {
            return;
        }
        cx.global_mut::<AppState>().settings.custom_exports.push(crate::settings::CustomExport {
            name,
            ext,
            command,
        });
        crate::settings::save(&cx.global::<AppState>().settings);
        if let Some(prefs) = self.prefs.as_ref() {
            let inputs = [
                prefs.custom_name_input.clone(),
                prefs.custom_ext_input.clone(),
                prefs.custom_command_input.clone(),
            ];
            for input in inputs {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        self.refresh_menus(window, cx);
        cx.notify();
    }

    fn prefs_remove_custom_export(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= cx.global::<AppState>().settings.custom_exports.len() {
            return;
        }
        cx.global_mut::<AppState>().settings.custom_exports.remove(index);
        crate::settings::save(&cx.global::<AppState>().settings);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    pub(crate) fn show_file_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = !self.workspace.sidebar_visible || self.workspace.sidebar_panel != SidePanel::Files;
        if changed {
            self.workspace.sidebar_visible = true;
            self.workspace.sidebar_panel = SidePanel::Files;
            self.persist_settings(window, cx);
        }
        if self.workspace.root.is_some() && !self.workspace.explorer.root_expanded {
            self.workspace.explorer.root_expanded = true;
            self.workspace.explorer.rebuild_rows();
            let root = self.workspace.root.clone().unwrap();
            if !self.workspace.explorer.entries.contains_key(&root) {
                self.load_dir(root, window, cx);
            }
        }
        self.explorer_focus.focus(window, cx);
        self.refresh_menus(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = !window.is_fullscreen();
        window.toggle_fullscreen();
        self.refresh_menus(window, cx);
        cx.notify();
        // 原生全屏切换是异步动画，styleMask 在动画结束后才变化：轮询到位后同步菜单勾选态。
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            for _ in 0..40 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                match this.update_in(cx, |this, window, cx| {
                    if window.is_fullscreen() == target {
                        this.refresh_menus(window, cx);
                        cx.notify();
                        true
                    } else {
                        false
                    }
                }) {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })
        .detach();
    }

    pub(crate) fn switch_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.workspace.docs.len();
        if len < 2 {
            return;
        }
        let Some(index) = self.workspace.active_index() else {
            return;
        };
        let next = (index as isize + delta).rem_euclid(len as isize) as usize;
        if let Some(id) = self.workspace.docs.get(next).map(|doc| doc.id) {
            self.activate_doc(id, window, cx);
        }
    }

    // ---- 资源管理器键盘操作 ----

    pub(crate) fn rename_selected_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.explorer.editing.is_some() {
            return;
        }
        let Some(selected) = self.workspace.explorer.selected.clone() else {
            return;
        };
        if self.row_for_path(&selected).is_some() {
            self.begin_rename_entry(selected, window, cx);
        }
    }

    pub(crate) fn delete_selected_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.explorer.editing.is_some() {
            return;
        }
        let Some(selected) = self.workspace.explorer.selected.clone() else {
            return;
        };
        let Some(row) = self.row_for_path(&selected) else {
            return;
        };
        self.prompt_delete_entry(row.path, row.is_dir, window, cx);
    }

    pub(crate) fn open_selected_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.explorer.editing.is_some() {
            return;
        }
        let Some(selected) = self.workspace.explorer.selected.clone() else {
            return;
        };
        let Some(row) = self.row_for_path(&selected) else {
            return;
        };
        self.on_explorer_row_click(row.path, row.is_dir, row.is_root, window, cx);
    }

    pub(crate) fn move_explorer_selection(
        &mut self,
        delta: isize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.explorer.editing.is_some() {
            return;
        }
        let rows = &self.workspace.explorer.rows;
        if rows.is_empty() {
            return;
        }
        let current = self
            .workspace
            .explorer
            .selected
            .as_ref()
            .and_then(|selected| rows.iter().position(|row| !row.is_new && &row.path == selected));
        let next = match current {
            Some(ix) => (ix as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
            None if delta >= 0 => rows.iter().position(|row| !row.is_new).unwrap_or(0),
            None => rows.iter().rposition(|row| !row.is_new).unwrap_or(0),
        };
        let Some(row) = rows.get(next) else {
            return;
        };
        if row.is_new {
            return;
        }
        let path = row.path.clone();
        self.workspace.explorer.selected = Some(path);
        self.workspace.explorer.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    // ---- 标签页 / 编辑区右键菜单 ----

    pub(crate) fn build_tab_menu(
        &mut self,
        tab_id: u64,
        mut menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        let weak = cx.entity().downgrade();
        for entry in menus::tab_menu() {
            match entry {
                MenuEntry::Separator => {
                    menu = menu.separator();
                }
                MenuEntry::Item { action, label } => {
                    let handler_weak = weak.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = handler_weak.update(cx, |this, cx| {
                            this.on_tab_menu_action(action, tab_id, window, cx);
                        });
                    }));
                }
            }
        }
        let _ = window;
        menu
    }

    fn on_tab_menu_action(
        &mut self,
        action: MenuAction,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MenuAction::CloseTab => self.request_close_tab(tab_id, window, cx),
            MenuAction::CloseOtherTabs => self.close_other_tabs(tab_id, window, cx),
            MenuAction::CloseRightTabs => self.close_tabs_to_right(tab_id, window, cx),
            _ => {}
        }
    }

    pub(crate) fn close_other_tabs(&mut self, keep_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .workspace
            .docs
            .iter()
            .filter(|doc| doc.id != keep_id)
            .map(|doc| doc.id)
            .collect();
        if !ids.is_empty() {
            self.continue_close(CloseRequest::CloseMany(ids), window, cx);
        }
    }

    pub(crate) fn close_tabs_to_right(&mut self, anchor_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.workspace.docs.iter().position(|doc| doc.id == anchor_id) else {
            return;
        };
        let ids: Vec<u64> = self
            .workspace
            .docs
            .iter()
            .skip(index + 1)
            .map(|doc| doc.id)
            .collect();
        if !ids.is_empty() {
            self.continue_close(CloseRequest::CloseMany(ids), window, cx);
        }
    }

    pub(crate) fn build_editor_menu(
        &mut self,
        editor_focus: FocusHandle,
        mut menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> PopupMenu {
        menu = menu.action_context(editor_focus);
        for entry in menus::editor_menu() {
            match entry {
                MenuEntry::Separator => {
                    menu = menu.separator();
                }
                MenuEntry::Item { action, label } => {
                    let boxed: Option<Box<dyn Action>> = match action {
                        MenuAction::Cut => Some(Box::new(InputCut)),
                        MenuAction::Copy => Some(Box::new(InputCopy)),
                        MenuAction::Paste => Some(Box::new(InputPaste)),
                        MenuAction::SelectAll => Some(Box::new(InputSelectAll)),
                        _ => None,
                    };
                    if let Some(boxed) = boxed {
                        menu = menu.menu(label, boxed);
                    }
                }
            }
        }
        menu
    }

    // ---- 快速打开（⇧⌘O） ----

    fn handle_quick_open_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // 标签栏「全部标签」下拉列表复用该按键拦截器：Esc 关闭。
        if self.tabs_dropdown && event.keystroke.key == "escape" {
            self.tabs_dropdown = false;
            cx.notify();
            return true;
        }
        if self.quick_open.is_none() {
            return false;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close_quick_open(window, cx);
                true
            }
            "up" => {
                let len = self.quick_open.as_ref().map_or(0, |state| state.results.len());
                if len > 0
                    && let Some(state) = self.quick_open.as_mut()
                {
                    state.selected = if state.selected == 0 {
                        len - 1
                    } else {
                        state.selected - 1
                    };
                    cx.notify();
                }
                true
            }
            "down" => {
                let len = self.quick_open.as_ref().map_or(0, |state| state.results.len());
                if len > 0
                    && let Some(state) = self.quick_open.as_mut()
                {
                    state.selected = if state.selected + 1 >= len {
                        0
                    } else {
                        state.selected + 1
                    };
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn open_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.is_some() {
            if let Some(input) = self.quick_open.as_ref().map(|state| state.input.clone()) {
                input.update(cx, |state, cx| state.focus(window, cx));
            }
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("搜索文件名…")
        });
        let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change => this.on_quick_open_query_changed(input, cx),
                InputEvent::PressEnter { .. } => this.open_quick_open_selected(window, cx),
                _ => {}
            }
        });
        self.quick_open = Some(QuickOpenState {
            input: input.clone(),
            query: String::new(),
            entries: None,
            results: Vec::new(),
            selected: 0,
            loading: false,
            _subs: vec![sub],
        });
        let cached_index = self.quick_open_index.borrow().clone();
        if let Some(entries) = cached_index {
            self.apply_quick_open_entries(entries);
        } else {
            self.start_quick_open_scan(window, cx);
        }
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(input) = this.quick_open.as_ref().map(|state| state.input.clone()) {
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(crate) fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.take().is_none() {
            return;
        }
        if let Some(id) = self.workspace.active {
            self.focus_doc(id, window, cx);
        } else {
            self.focus_root(window, cx);
        }
        cx.notify();
    }

    fn on_quick_open_query_changed(
        &mut self,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        let query = input.read(cx).value().to_string();
        if let Some(state) = self.quick_open.as_mut() {
            state.query = query;
            state.selected = 0;
        }
        self.recompute_quick_open_results();
        cx.notify();
    }

    fn apply_quick_open_entries(&mut self, entries: Rc<Vec<QuickOpenEntry>>) {
        if let Some(state) = self.quick_open.as_mut() {
            state.results = quick_open::filter_entries(
                &entries,
                &state.query,
                quick_open::MAX_RESULTS,
            );
            state.entries = Some(entries);
            state.loading = false;
            if state.selected >= state.results.len() {
                state.selected = state.results.len().saturating_sub(1);
            }
        }
    }

    fn recompute_quick_open_results(&mut self) {
        let entries = self.quick_open_index.borrow().clone();
        if let Some(state) = self.quick_open.as_mut() {
            state.entries = entries.clone();
            state.results = entries
                .as_ref()
                .map(|entries| {
                    quick_open::filter_entries(entries, &state.query, quick_open::MAX_RESULTS)
                })
                .unwrap_or_default();
            if state.selected >= state.results.len() {
                state.selected = state.results.len().saturating_sub(1);
            }
        }
    }

    fn start_quick_open_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.workspace.root.clone() else {
            self.quick_open_scanning = false;
            if let Some(state) = self.quick_open.as_mut() {
                state.entries = Some(Rc::new(Vec::new()));
                state.results.clear();
                state.selected = 0;
                state.loading = false;
            }
            return;
        };
        self.quick_open_scanning = true;
        self.quick_open_generation += 1;
        let generation = self.quick_open_generation;
        let cache = self.quick_open_index.clone();
        if let Some(state) = self.quick_open.as_mut() {
            state.loading = true;
        }
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let entries = cx
                .background_spawn(async move { quick_open::collect_index(&root) })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if this.quick_open_generation != generation {
                    return;
                }
                this.quick_open_scanning = false;
                let entries = Rc::new(entries);
                *cache.borrow_mut() = Some(entries.clone());
                if let Some(state) = this.quick_open.as_mut() {
                    state.results = quick_open::filter_entries(
                        &entries,
                        &state.query,
                        quick_open::MAX_RESULTS,
                    );
                    state.entries = Some(entries);
                    state.loading = false;
                    if state.selected >= state.results.len() {
                        state.selected = state.results.len().saturating_sub(1);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 文件监听刷新或工作区根变化后让快速打开索引失效并按需重建。
    fn invalidate_quick_open_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        *self.quick_open_index.borrow_mut() = None;
        self.quick_open_generation += 1;
        self.quick_open_scanning = false;
        if let Some(state) = self.quick_open.as_mut() {
            state.entries = None;
            state.results.clear();
            state.selected = 0;
            state.loading = true;
        }
        if self.quick_open.is_some() {
            self.start_quick_open_scan(window, cx);
        }
    }

    fn open_quick_open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.quick_open.as_ref().and_then(|state| {
            let entries = state.entries.as_ref()?;
            let &entry_index = state.results.get(state.selected)?;
            entries.get(entry_index).map(|entry| entry.path.clone())
        }) else {
            return;
        };
        self.close_quick_open(window, cx);
        self.open_path(path, window, cx);
    }

    fn open_quick_open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.close_quick_open(window, cx);
        self.open_path(path, window, cx);
    }

    // ---- 命令面板（⇧⌘P） ----

    /// 打开命令面板：先关掉其它浮层（偏好设置 / 快速打开 / 查找条 / 标签下拉），
    /// 用当前菜单状态构建命令列表，焦点落到面板输入框（编辑器随之失焦，
    /// 所见即所得视图的按键处理随之失效）。未保存对话框出现时不抢焦点。
    pub(crate) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        if self.palette.is_some() {
            if let Some(input) = self.palette.as_ref().map(|state| state.input.clone()) {
                input.update(cx, |state, cx| state.focus(window, cx));
            }
            return;
        }
        if self.prefs.is_some() {
            self.close_prefs(window, cx);
        }
        if self.quick_open.is_some() {
            self.close_quick_open(window, cx);
        }
        if self.find.is_some() {
            self.close_find_bar(window, cx);
        }
        self.tabs_dropdown = false;

        let menu_state = self.menu_state(window, cx);
        let mac = cx.platform_info().is_mac();
        let commands = Rc::new(command_palette::collect_commands(&menu_state, mac));
        log::info!("命令面板已打开: 可用命令 {} 条", commands.len());
        let recent = cx.global::<AppState>().settings.recent_commands.clone();
        let results = command_palette::ranked(&commands, "", &recent);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("输入命令名、菜单路径或关键词…")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.on_palette_query_changed(input, cx),
                InputEvent::PressEnter { .. } => this.execute_palette_selected(window, cx),
                _ => {}
            },
        );
        self.palette = Some(PaletteState {
            input: input.clone(),
            query: String::new(),
            commands,
            results,
            selected: 0,
            scroll: ScrollHandle::new(),
            _subs: vec![sub],
        });
        // 焦点必须离开编辑器（隔离按键），延后落到面板输入框。
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(input) = this.palette.as_ref().map(|state| state.input.clone()) {
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(crate) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_none() {
            return;
        }
        // 焦点回到打开前的位置（编辑器光标行列不变——编辑器只是失焦，没有被动过）。
        if self.workspace.active.is_some() {
            self.restore_editor_focus(window, cx);
        } else {
            self.focus_root(window, cx);
        }
        cx.notify();
    }

    /// 命令面板打开时的按键仲裁（先于快速打开 / 查找 / 搜索 / 编辑器拦截器执行）：
    /// - Esc 关闭；↑ / ↓ 移动选中；
    /// - 输入框聚焦时放行编辑按键（打字 / 光标 / 回车 / 撤销 / 剪贴板）；
    /// - 其余按键一律吞掉——⌘1、F8、⌘P、⌘S 都不能落到文档（文档字节不变）。
    fn handle_palette_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(palette) = self.palette.as_ref() else {
            return false;
        };
        // kit 对话框（未保存确认等）打开期间全部放行：对话框在最上层。
        if window.has_active_dialog(cx) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        let cmd = if cx.platform_info().is_mac() {
            modifiers.platform
        } else {
            modifiers.control
        };
        if key == "escape" && !cmd {
            self.close_command_palette(window, cx);
            return true;
        }
        if !cmd && !modifiers.alt && !modifiers.function {
            match key {
                "up" => {
                    self.move_palette_selection(-1, cx);
                    return true;
                }
                "down" => {
                    self.move_palette_selection(1, cx);
                    return true;
                }
                _ => {}
            }
        }
        let input_focused = palette
            .input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if input_focused {
            // 输入框编辑按键放行：普通字符（含 shift）、光标 / 删除、回车。
            let plain = !modifiers.platform
                && !modifiers.control
                && !modifiers.alt
                && !modifiers.function;
            if plain
                && (event.keystroke.key_char.is_some()
                    || matches!(
                        key,
                        "enter" | "backspace" | "delete" | "left" | "right" | "home" | "end"
                    ))
            {
                return false;
            }
            // 剪贴板与撤销交给输入框（⇧⌘Z 也属于撤销）。
            if cmd && !modifiers.alt && key == "z"
                || cmd && !modifiers.alt && !modifiers.shift && matches!(key, "c" | "v" | "x" | "a")
            {
                return false;
            }
        }
        // 其余按键一律吞掉。
        true
    }

    fn move_palette_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.palette.as_ref().map_or(0, |state| state.results.len());
        if len == 0 {
            return;
        }
        if let Some(state) = self.palette.as_mut() {
            let current = state.selected as isize;
            let next = (current + delta).rem_euclid(len as isize) as usize;
            state.selected = next;
            // 选中行始终可见：滚动距离按选中行实际边界计算（首尾循环同样生效）。
            // scroll_to_item 在下一帧 prepaint 消费；列表尚未完成首帧布局时
            // child_bounds 为空，消费时会自动跳过，不影响后续按键。
            state.scroll.scroll_to_item(next);
        }
        cx.notify();
    }

    fn on_palette_query_changed(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        let query = input.read(cx).value().to_string();
        if let Some(state) = self.palette.as_mut() {
            state.query = query;
            state.selected = 0;
            state.scroll.scroll_to_item(0);
            let recent = cx.global::<AppState>().settings.recent_commands.clone();
            let commands = state.commands.clone();
            let query = state.query.clone();
            state.results = command_palette::ranked(&commands, &query, &recent);
        }
        cx.notify();
    }

    /// 执行选中的命令：记录最近使用（持久化到 settings.json）→ 先关闭面板（焦点
    /// 回到打开前的位置）→ 延后派发与菜单项完全相同的动作实例（同一套 menu_flags
    /// 条件挂载；焦点已恢复，os_action 六项也落在编辑器上）。
    fn execute_palette_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((action, id)) = self.palette.as_ref().and_then(|state| {
            let &index = state.results.get(state.selected)?;
            state
                .commands
                .get(index)
                .map(|command| (command.action.clone(), command.id.clone()))
        }) else {
            return;
        };
        {
            let global = cx.global_mut::<AppState>();
            global.settings.record_recent_command(&id);
            crate::settings::save(&global.settings);
        }
        let boxed = match &action {
            CommandAction::ToggleTheme => Box::new(ToggleTheme) as Box<dyn Action>,
            CommandAction::Menu(native) => boxed_native_action(native),
        };
        self.close_command_palette(window, cx);
        window.defer(cx, move |window, cx| {
            window.dispatch_action(boxed, cx);
        });
    }

    /// 命令面板浮层：顶部约 12% 高度居中，宽 min(640, 窗口宽 − 80)；
    /// 输入框（搜索图标 + 清空按钮）→ 结果列表（最多约 12 行，超出内部滚动）
    /// → 底部按键提示。
    fn render_command_palette(
        &self,
        window: &Window,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.palette.as_ref() else {
            return div().into_any_element();
        };
        let viewport = window.viewport_size();
        let card_width = px(640.).min(viewport.width - px(80.));
        let top = viewport.height * 0.12;
        let backdrop_alpha = if palette.is_dark { 0.45 } else { 0.28 };
        let query = state.query.clone();

        // 名字按字符分组渲染：命中的字符用强调色加粗。
        let render_name = |name: &str, positions: &[usize]| {
            let matched: HashSet<usize> = positions.iter().copied().collect();
            let mut groups: Vec<(String, bool)> = Vec::new();
            for (index, ch) in name.chars().enumerate() {
                match groups.last_mut() {
                    Some((text, is_match)) if *is_match == matched.contains(&index) => {
                        text.push(ch)
                    }
                    _ => groups.push((ch.to_string(), matched.contains(&index))),
                }
            }
            div()
                .flex()
                .flex_row()
                .min_w(px(0.))
                .max_w(relative(0.62))
                .truncate()
                .children(groups.into_iter().map(|(text, is_match)| {
                    div()
                        .when(is_match, |el| {
                            el.text_color(palette.accent)
                                .font_weight(FontWeight::BOLD)
                        })
                        .child(text)
                }))
        };

        let rows: Vec<AnyElement> = if state.results.is_empty() {
            vec![div()
                .px(px(14.))
                .py(px(18.))
                .text_size(px(13.))
                .text_color(palette.fg_muted)
                .child("没有匹配的命令")
                .into_any_element()]
        } else {
            state
                .results
                .iter()
                .enumerate()
                .filter_map(|(row_index, &command_index)| {
                    let command = state.commands.get(command_index)?;
                    let selected = row_index == state.selected;
                    let name = command.name.clone();
                    let path = command.path.clone();
                    let shortcut = command.shortcut.map(str::to_string);
                    let positions = command_palette::match_command(&query, command)
                        .map(|m| m.name_positions)
                        .unwrap_or_default();
                    Some(
                        div()
                            .id(("palette-row", row_index))
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .px(px(14.))
                            .py(px(6.))
                            .cursor_pointer()
                            .when(selected, |this| this.bg(palette.selected_bg))
                            .hover(|style| style.bg(palette.hover_bg))
                            .aria_label(format!("{name} {path}"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if let Some(state) = this.palette.as_mut() {
                                    state.selected = row_index;
                                }
                                this.execute_palette_selected(window, cx);
                            }))
                            .test_support()
                            .child(render_name(&name, &positions))
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .flex_1()
                                    .text_right()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(palette.fg_muted)
                                    .child(path),
                            )
                            .children(shortcut.map(|keys| {
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(palette.fg_secondary)
                                    .font_family(crate::shell::mono_family())
                                    .child(keys)
                            }))
                            .into_any_element(),
                    )
                })
                .collect()
        };

        let clear_visible = !query.is_empty();
        let input_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .h(px(36.))
            .border_b(px(DIVIDER))
            .border_color(palette.border)
            .child(
                svg()
                    .path(IconName::Search.path())
                    .size(px(14.))
                    .flex_shrink_0()
                    .text_color(palette.fg_muted),
            )
            .child(
                Input::new(&state.input)
                    .id("palette-input")
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .h(px(30.))
                    .flex_1()
                    .text_size(px(13.))
                    .aria_label("命令面板输入"),
            )
            .when(clear_visible, |el| {
                el.child(
                    div()
                        .id("palette-clear")
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_SM))
                        .cursor_pointer()
                        .aria_label("清空命令搜索")
                        .hover(|style| style.bg(palette.hover_bg))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            if let Some(input) =
                                this.palette.as_ref().map(|state| state.input.clone())
                            {
                                input.update(cx, |state, cx| {
                                    state.set_value("", window, cx)
                                });
                            }
                        }))
                        .test_support()
                        .child(
                            svg()
                                .path(IconName::X.path())
                                .size(px(11.))
                                .text_color(palette.fg_muted),
                        ),
                )
            });

        let backdrop = div()
            .id("palette-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(hsla(0., 0., 0., backdrop_alpha))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_command_palette(window, cx);
            }));

        div()
            .id("palette-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .child(backdrop)
            .child(
                div()
                    .absolute()
                    .top(top)
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("palette-card")
                            .w(card_width)
                            .flex()
                            .flex_col()
                            .bg(palette.elevated)
                            .border(px(DIVIDER))
                            .border_color(palette.border)
                            .rounded(px(RADIUS_LG))
                            .overflow_hidden()
                            .shadow_lg()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(input_row)
                            .child(
                                div()
                                    .id("palette-results")
                                    .flex()
                                    .flex_col()
                                    .max_h(px(400.))
                                    .overflow_y_scroll()
                                    .track_scroll(&state.scroll)
                                    .children(rows),
                            )
                            .child(
                                div()
                                    .px(px(12.))
                                    .py(px(7.))
                                    .border_t(px(DIVIDER))
                                    .border_color(palette.border)
                                    .text_center()
                                    .text_size(px(11.))
                                    .text_color(palette.fg_muted)
                                    .child("↑↓ 选择 · Enter 执行 · Esc 关闭"),
                            ),
                    ),
            )
            .into_any_element()
    }


    fn render_quick_open(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.quick_open.as_ref() else {
            return div().into_any_element();
        };
        let rows: Vec<AnyElement> = match state.entries.as_ref() {
            Some(entries) if !state.results.is_empty() => state
                .results
                .iter()
                .enumerate()
                .filter_map(|(row_index, &entry_index)| {
                    let entry = entries.get(entry_index)?;
                    let selected = row_index == state.selected;
                    let path = entry.path.clone();
                    let name = entry.name.clone();
                    let relative_path = entry.relative.clone();
                    Some(
                        div()
                            .id(("quick-open-row", row_index))
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .px(px(14.))
                            .py(px(7.))
                            .cursor_pointer()
                            .when(selected, |this| this.bg(palette.selected_bg))
                            .hover(|style| style.bg(palette.hover_bg))
                            .aria_label(format!("{name} {relative_path}"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_quick_open_path(path.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .flex_shrink_0()
                                    .max_w(relative(0.55))
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(palette.fg)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .flex_1()
                                    .text_right()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(palette.fg_muted)
                                    .child(relative_path),
                            )
                            .into_any_element(),
                    )
                })
                .collect(),
            Some(_) => vec![
                div()
                    .px(px(14.))
                    .py(px(18.))
                    .text_size(px(13.))
                    .text_color(palette.fg_muted)
                    .child("没有匹配的文件")
                    .into_any_element(),
            ],
            None => vec![
                div()
                    .px(px(14.))
                    .py(px(18.))
                    .text_size(px(13.))
                    .text_color(palette.fg_muted)
                    .child("正在索引工作区…")
                    .into_any_element(),
            ],
        };

        let backdrop = if palette.is_dark { 0.55 } else { 0.32 };
        div()
            .id("quick-open-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(hsla(0., 0., 0., backdrop))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_quick_open(window, cx);
            }))
            .child(
                div()
                    .absolute()
                    .top(px(96.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("quick-open-card")
                            .w(px(560.))
                            .max_w(relative(0.88))
                            .flex()
                            .flex_col()
                            .bg(palette.elevated)
                            .border(px(DIVIDER))
                            .border_color(palette.border)
                            .rounded(px(RADIUS_LG))
                            .overflow_hidden()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .px(px(12.))
                                    .py(px(10.))
                                    .border_b(px(DIVIDER))
                                    .border_color(palette.border)
                                    .child(
                                        Input::new(&state.input)
                                            .id("quick-open-input")
                                            .small()
                                            .h(px(34.))
                                            .px(px(10.))
                                            .text_size(px(13.))
                                            .aria_label("快速打开"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("quick-open-results")
                                    .flex()
                                    .flex_col()
                                    .max_h(px(360.))
                                    .overflow_y_scroll()
                                    .children(rows),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ---- 跨文件搜索（⇧⌘F / 侧边栏搜索面板） ----

    /// 打开侧边栏并切到搜索面板，把焦点放进输入框（不翻转侧边栏可见性）。
    pub(crate) fn open_search_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.sidebar_visible = true;
        self.workspace.sidebar_panel = SidePanel::Search;
        if self.search.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .context_menu(false)
                    .placeholder("搜索")
            });
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.on_search_query_changed(input, window, cx),
                    InputEvent::PressEnter { .. } => this.on_search_enter(window, cx),
                    _ => {}
                },
            );
            self.search = Some(SearchPanelState {
                input: input.clone(),
                input_text: String::new(),
                executed_query: String::new(),
                options: SearchOptions::default(),
                files: Vec::new(),
                outcome: None,
                rows: Rc::new(Vec::new()),
                selected: None,
                searching: false,
                error: None,
                scheduled: false,
                generation: 0,
                cancel: None,
                list: ListState::new(0, ListAlignment::Top, px(400.0))
                    .with_uniform_item_height(px(crate::shell::TREE_ROW_HEIGHT)),
                row_count: 0,
                _subs: vec![sub],
            });
        }
        self.persist_settings(window, cx);
        self.refresh_menus(window, cx);
        let input = self.search.as_ref().map(|state| state.input.clone());
        window.defer(cx, move |window, cx| {
            if let Some(input) = input {
                input.update(cx, |state, cx| state.focus(window, cx));
            }
        });
        cx.notify();
    }

    fn search_input_text(&self, cx: &App) -> String {
        self.search
            .as_ref()
            .map(|state| state.input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn on_search_query_changed(&mut self, input: &Entity<InputState>, _window: &mut Window, cx: &mut Context<Self>) {
        let text = input.read(cx).value().to_string();
        if let Some(state) = self.search.as_mut() {
            state.input_text = text;
            state.selected = None;
        }
        self.schedule_search(cx);
        cx.notify();
    }

    /// 输入防抖 200ms 后重新搜索。
    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.search.as_mut() else {
            return;
        };
        if state.scheduled {
            return;
        }
        state.scheduled = true;
        let this = cx.entity();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(state) = this.search.as_mut() {
                    state.scheduled = false;
                }
                this.start_search(cx);
            });
        })
        .detach();
        let _ = this;
    }

    /// 输入框回车：查询未变时打开选中的匹配，否则立即重新搜索。
    fn on_search_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search_input_text(cx);
        let fresh = self
            .search
            .as_ref()
            .is_some_and(|state| !state.searching && state.executed_query == text);
        if fresh {
            self.open_search_selected(window, cx);
        } else {
            self.start_search(cx);
        }
    }

    /// 启动一次后台搜索（分批扫描，带取消标志与代数计数）。
    pub(crate) fn start_search(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.search.as_mut() else {
            return;
        };
        let query = state.input_text.trim().to_string();
        state.executed_query = query.clone();
        state.selected = None;
        state.outcome = None;
        state.rows = Rc::new(Vec::new());
        state.row_count = 0;
        state.list.reset(0);
        if query.is_empty() {
            state.files.clear();
            state.searching = false;
            state.error = None;
            if let Some(cancel) = &state.cancel {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            cx.notify();
            return;
        }
        let matcher = match search::Matcher::compile(&query, state.options) {
            Ok(matcher) => matcher,
            Err(err) => {
                state.searching = false;
                state.error = Some(err);
                state.files.clear();
                if let Some(cancel) = &state.cancel {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                cx.notify();
                return;
            }
        };
        state.error = None;
        state.generation += 1;
        let generation = state.generation;
        if let Some(cancel) = &state.cancel {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let cancel = Rc::new(std::sync::atomic::AtomicBool::new(false));
        state.cancel = Some(cancel.clone());
        state.searching = true;
        let Some(root) = self.workspace.root.clone() else {
            state.searching = false;
            cx.notify();
            return;
        };
        let options = state.options;
        let index_root = root.clone();
        cx.spawn(async move |weak, cx| {
            let files = cx
                .background_spawn(async move { quick_open::collect_index(&index_root) })
                .await;
            for batch in files.chunks(64) {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let paths: Vec<PathBuf> =
                    batch.iter().map(|entry| entry.path.clone()).collect();
                let scan_root = root.clone();
                let batch_matcher = matcher.clone();
                let results = cx
                    .background_spawn(async move {
                        paths
                            .iter()
                            .filter_map(|path| {
                                batch_matcher
                                    .as_ref()
                                    .and_then(|matcher| {
                                        search::scan_file(&scan_root, path, matcher, options)
                                    })
                            })
                            .filter(|file| !file.hits.is_empty())
                            .collect::<Vec<FileResult>>()
                    })
                    .await;
                let _ = weak.update_in(cx, |this, _window, cx| {
                    if let Some(state) = this.search.as_mut() {
                        if state.generation != generation
                            || cancel.load(std::sync::atomic::Ordering::Relaxed)
                        {
                            return;
                        }
                        state.files.extend(results.iter().cloned());
                        let files_snapshot = state.files.clone();
                        state.rebuild_rows(&files_snapshot);
                        cx.notify();
                    }
                });
            }
            let _ = weak.update_in(cx, |this, _window, cx| {
                if let Some(state) = this.search.as_mut() {
                    if state.generation != generation
                        || cancel.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        return;
                    }
                    state.searching = false;
                    state.finish();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 搜索面板的按键：输入框聚焦时 ↑/↓ 移动选中、Esc 清空或归还焦点。
    fn handle_search_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.search.as_ref() else {
            return false;
        };
        let input_focused = state.input.read(cx).focus_handle(cx).is_focused(window);
        if !input_focused {
            return false;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                let text = self.search_input_text(cx);
                if !text.is_empty() {
                    if let Some(state) = self.search.as_ref() {
                        let input = state.input.clone();
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    if let Some(state) = self.search.as_mut() {
                        state.input_text.clear();
                        state.executed_query.clear();
                        state.outcome = None;
                        state.files.clear();
                        state.rows = Rc::new(Vec::new());
                        state.selected = None;
                        state.row_count = 0;
                        state.list.reset(0);
                    }
                } else {
                    self.restore_editor_focus(window, cx);
                }
                cx.notify();
                true
            }
            "up" | "down" => {
                let delta: isize = if event.keystroke.key == "up" { -1 } else { 1 };
                self.move_search_selection(delta, cx);
                true
            }
            _ => false,
        }
    }

    fn move_search_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(state) = self.search.as_mut() else {
            return;
        };
        let hit_rows: Vec<usize> = state
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| matches!(row, SearchRow::Hit(..)))
            .map(|(index, _)| index)
            .collect();
        if hit_rows.is_empty() {
            return;
        }
        let current = state
            .selected
            .and_then(|selected| hit_rows.iter().position(|&index| index == selected));
        let next_position = match current {
            Some(position) => (position as isize + delta)
                .clamp(0, hit_rows.len() as isize - 1) as usize,
            None if delta >= 0 => 0,
            None => hit_rows.len() - 1,
        };
        let next = hit_rows[next_position];
        state.selected = Some(next);
        state.list.scroll_to_reveal_item(next);
        cx.notify();
    }

    /// 打开选中的匹配并定位；焦点回到编辑器。
    fn open_search_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.search.as_ref() else {
            return;
        };
        let Some(selected) = state.selected else {
            return;
        };
        let rows = state.rows.clone();
        if let Some(SearchRow::Hit(file_ix, hit_ix)) = rows.get(selected) {
            let (file_ix, hit_ix) = (*file_ix, *hit_ix);
            self.open_search_match(file_ix, hit_ix, window, cx);
        }
    }

    /// 打开某个匹配（点击行 / 组头 / 键盘选中）；计算定位目标后交给 open_path。
    pub(crate) fn open_search_match(
        &mut self,
        file_ix: usize,
        hit_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.search.as_ref() else {
            return;
        };
        // 搜索过程中允许点击已出现的匹配：优先用最终结果，否则用累计结果。
        let files: &[FileResult] = match &state.outcome {
            Some(outcome) => &outcome.files,
            None => &state.files,
        };
        let Some(file) = files.get(file_ix) else {
            return;
        };
        let Some(hit) = file.hits.get(hit_ix) else {
            return;
        };
        let path = file.path.clone();
        // 定位方式按目标文档的当前视图决定：未打开的 Markdown 默认所见即所得；
        // 已打开的按其视图模式（源码模式走源码定位）。
        let is_markdown_wysiwyg = match self
            .workspace
            .doc_id_for_path(&path)
            .and_then(|id| self.workspace.doc(id))
        {
            Some(doc) => {
                doc.kind == crate::document::DocKind::Markdown
                    && doc.editor.view_mode() == Some(ViewMode::Wysiwyg)
            }
            None => {
                crate::document::DocKind::from_path(&path) == crate::document::DocKind::Markdown
            }
        };
        let reveal = if is_markdown_wysiwyg {
            let occurrence = file.hits[..hit_ix]
                .iter()
                .rev()
                .take_while(|prior| prior.line == hit.line)
                .count();
            PendingReveal::Markdown {
                line: hit.line,
                occurrence,
                text: hit.text.clone(),
            }
        } else {
            PendingReveal::Source {
                line: hit.line,
                start: hit.start,
                len: hit.len,
                text: hit.text.clone(),
            }
        };
        self.pending_reveal = Some((path.clone(), reveal));
        self.open_path(path, window, cx);
        cx.notify();
    }

    /// 文档激活后执行待处理的搜索定位。
    fn maybe_run_pending_reveal(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, reveal)) = self.pending_reveal.clone() else {
            return;
        };
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        if doc.path.as_deref() != Some(path.as_path()) {
            return;
        }
        self.pending_reveal = None;
        match reveal {
            PendingReveal::Source { line, start, len, text } => {
                let state = doc.editor.state();
                let buffer = state.read(cx).value().to_string();
                // 编辑器缓冲把 CRLF 归一成 \n，行首按缓冲区内容重算。
                let line_start = search::line_start_of(&buffer, line);
                let from = (line_start + start).min(buffer.len());
                let range = search::resolve_buffer_range(&buffer, &(from..from + len), &text);
                state.update(cx, |editor, cx| {
                    editor.set_selected_range(range, cx);
                    editor.focus(window, cx);
                });
            }
            PendingReveal::Markdown { line, occurrence, text } => {
                let Some(view) = doc.editor.markdown_view() else {
                    return;
                };
                let found = view.update(cx, |view, cx| {
                    view.reveal_line_match(line, occurrence, &text, window, cx)
                });
                if found {
                    let view_focus = view.downgrade();
                    window.defer(cx, move |window, cx| {
                        if let Some(view) = view_focus.upgrade() {
                            view.update(cx, |view, cx| view.focus(window, cx));
                        }
                    });
                }
            }
        }
        self.refresh_menus(window, cx);
        cx.notify();
    }

    // ---- 专注模式 / 打字机模式 ----

    /// 专注模式（F8）：非活动块变暗。作用于所有所见即所得视图。
    pub(crate) fn set_focus_mode(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_mode == on {
            return;
        }
        self.focus_mode = on;
        for doc in &self.workspace.docs {
            if let Some(view) = doc.editor.markdown_view() {
                view.update(cx, |view, cx| view.set_focus_mode(on, cx));
            }
        }
        self.refresh_menus(window, cx);
        cx.notify();
        let _ = window;
    }

    /// 打字机模式（F9）：光标移动/输入时把光标行滚到视口约 45% 高度。
    pub(crate) fn set_typewriter_mode(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.typewriter_mode == on {
            return;
        }
        self.typewriter_mode = on;
        for doc in &self.workspace.docs {
            if let Some(view) = doc.editor.markdown_view() {
                view.update(cx, |view, cx| view.set_typewriter_mode(on, cx));
            }
        }
        self.refresh_menus(window, cx);
        cx.notify();
        let _ = window;
    }

    // ---- 打开文档 ----

    pub(crate) fn prompt_open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("打开文件".into()),
        });
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = receiver.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    for path in paths {
                        this.open_path(path, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    window.push_notification(
                        Notification::error(format!("无法打开文件选择器：{err}")),
                        cx,
                    );
                }
                Err(_) => {}
            });
        })
        .detach();
    }

    pub(crate) fn prompt_open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("打开文件夹".into()),
        });
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = receiver.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.set_workspace_root(path, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    window.push_notification(
                        Notification::error(format!("无法打开文件夹选择器：{err}")),
                        cx,
                    );
                }
                Err(_) => {}
            });
        })
        .detach();
    }

    pub(crate) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path = normalize_path(&path);
        if let Some(id) = self.workspace.doc_id_for_path(&path) {
            self.record_recent_file(&path, cx);
            self.activate_doc(id, window, cx);
            return;
        }
        if !self.pending_opens.insert(path.clone()) {
            return;
        }
        // 只打开文件时，以文件所在目录作为工作区根。
        if self.workspace.root.is_none()
            && let Some(parent) = path.parent().map(Path::to_path_buf)
        {
            self.set_workspace_root(parent, window, cx);
        }

        let this = cx.entity();
        let load_path = path.clone();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = cx
                .background_spawn(async move { load_text_file(&load_path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending_opens.remove(&path);
                match result {
                    Ok(loaded) => {
                        if let Some(id) = this.workspace.doc_id_for_path(&path) {
                            this.activate_doc(id, window, cx);
                        } else {
                            this.insert_loaded_doc(path, loaded, window, cx);
                        }
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(err.message(&path)).title("无法打开文件"),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn insert_loaded_doc(
        &mut self,
        path: PathBuf,
        loaded: document::LoadedText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.insert_loaded_doc_with_overlay(path, loaded, None, window, cx)
    }

    /// 插入一个已读取的文档；`overlay` 非空时（崩溃恢复）编辑器装入快照内容并标为未保存。
    fn insert_loaded_doc_with_overlay(
        &mut self,
        path: PathBuf,
        loaded: document::LoadedText,
        overlay: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let language = language_for_path(Some(&path));
        let kind = DocKind::from_path(&path);
        let saved_text = loaded.text;
        let text = overlay.unwrap_or_else(|| saved_text.clone());
        let dirty = text != saved_text;
        let word_count = document::count_words(&text);
        let editor_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language.id)
                .line_number(true)
                .folding(true)
                .soft_wrap(false)
                .context_menu(false)
                .default_value(text.clone())
        });
        let editor = match kind {
            DocKind::Markdown => {
                let doc_dir = path.parent().map(Path::to_path_buf);
                let view = cx.new(|cx| MarkdownView::new(&text, doc_dir, cx));
                EditorHandle::markdown(view, editor_state.clone())
            }
            DocKind::PlainText => EditorHandle::plain(editor_state.clone(), language),
        };
        let id = self.workspace.alloc_doc_id();
        self.subscribe_editor(id, &editor_state, cx);
        if let Some(view) = editor.markdown_view() {
            self.subscribe_markdown_view(id, &view, cx);
        }
        self.record_recent_file(&path, cx);
        self.workspace.docs.push(OpenDoc {
            id,
            path: Some(path),
            kind,
            dirty,
            line_endings: loaded.line_endings,
            editor,
            saved_text,
            word_count,
            untitled_name: None,
            import_media: None,
        });
        // 崩溃恢复：以快照内容为「上次快照」基线，避免立刻重复写同一快照。
        if dirty {
            self.snapshot_hashes
                .insert(id, session::fnv1a(text.as_bytes()));
        }
        self.activate_new_doc(id, window, cx);
        id
    }

    pub(crate) fn new_untitled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 未命名编号跨窗口唯一（应用级计数）。
        let number = cx.global_mut::<AppState>().next_untitled();
        let language = language_for_path(None);
        let editor_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language.id)
                .line_number(true)
                .folding(true)
                .soft_wrap(false)
                .context_menu(false)
                .default_value("")
        });
        let view = cx.new(|cx| MarkdownView::new("", None, cx));
        let editor = EditorHandle::markdown(view.clone(), editor_state.clone());
        let id = self.workspace.alloc_doc_id();
        self.subscribe_editor(id, &editor_state, cx);
        self.subscribe_markdown_view(id, &view, cx);
        self.workspace.docs.push(OpenDoc {
            id,
            path: None,
            kind: DocKind::Markdown,
            dirty: false,
            line_endings: LineEndings::Lf,
            editor,
            saved_text: String::new(),
            word_count: 0,
            untitled_name: Some(format!("未命名-{number}")),
            import_media: None,
        });
        self.activate_new_doc(id, window, cx);
        self.refresh_menus(window, cx);
    }

    pub(crate) fn subscribe_editor(
        &mut self,
        doc_id: u64,
        state: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        let change = cx.subscribe(state, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.on_editor_changed(&entity, cx);
            }
        });
        let observe = cx.observe(state, |this, entity, cx| {
            this.on_editor_notify(&entity, cx);
        });
        self.subscriptions.insert(doc_id, vec![change, observe]);
    }

    pub(crate) fn subscribe_markdown_view(
        &mut self,
        doc_id: u64,
        view: &Entity<MarkdownView>,
        cx: &mut Context<Self>,
    ) {
        let view_id = view.entity_id();
        let change = cx.subscribe(view, move |this, _view, _event: &MarkdownViewEvent, cx| {
            this.on_markdown_changed(view_id, cx);
        });
        let observe = cx.observe(view, move |this, _view, cx| {
            this.on_markdown_view_notify(view_id, cx);
        });
        self.subscriptions
            .entry(doc_id)
            .or_default()
            .extend([change, observe]);
    }

    fn doc_id_for_markdown_view(&self, view_id: EntityId) -> Option<u64> {
        self.workspace
            .docs
            .iter()
            .find(|doc| match &doc.editor {
                EditorHandle::Markdown { view, .. } => view.entity_id() == view_id,
                EditorHandle::Plain { .. } => false,
            })
            .map(|doc| doc.id)
    }

    fn on_markdown_changed(&mut self, view_id: EntityId, cx: &mut Context<Self>) {
        let Some(doc_id) = self.doc_id_for_markdown_view(view_id) else {
            return;
        };
        let Some((len, words)) = self
            .workspace
            .doc(doc_id)
            .map(|doc| (doc.editor.text_len(cx), doc.editor.word_count(cx)))
        else {
            return;
        };
        let needs_text = self
            .workspace
            .doc(doc_id)
            .is_some_and(|doc| !doc.dirty || len == doc.saved_text.len());
        let text = needs_text.then(|| {
            self.workspace
                .doc(doc_id)
                .map(|doc| doc.editor.text(cx))
                .unwrap_or_default()
        });
        if let Some(doc) = self.workspace.doc_mut(doc_id) {
            if let Some(text) = text {
                doc.update_dirty_and_words(&text);
            } else {
                // 长文档逐键输入：长度与保存态不同即可判定脏，不拼回全文。
                doc.word_count = words;
            }
        }
        self.mark_find_dirty();
        self.schedule_snapshot(cx);
        self.note_doc_edited(doc_id, cx);
        cx.notify();
    }

    fn on_markdown_view_notify(&mut self, view_id: EntityId, cx: &mut Context<Self>) {
        let Some(active_id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(active_id) else {
            return;
        };
        let matches = match &doc.editor {
            EditorHandle::Markdown { view, .. } => view.entity_id() == view_id,
            EditorHandle::Plain { .. } => false,
        };
        if !matches {
            return;
        }
        let (line, column) = doc.editor.cursor_position(cx);
        if self.cursor_cache != Some((active_id, line, column)) {
            self.cursor_cache = Some((active_id, line, column));
            cx.notify();
        }
    }

    pub(crate) fn on_editor_changed(&mut self, entity: &Entity<EditorState>, cx: &mut Context<Self>) {
        let Some(doc_id) = self
            .workspace
            .docs
            .iter()
            .find(|doc| doc.editor.state().entity_id() == entity.entity_id())
            .map(|doc| doc.id)
        else {
            return;
        };
        let text = self
            .workspace
            .doc(doc_id)
            .map(|doc| doc.editor.text(cx))
            .unwrap_or_default();
        if let Some(doc) = self.workspace.doc_mut(doc_id) {
            doc.update_dirty_and_words(&text);
        }
        self.mark_find_dirty();
        self.schedule_snapshot(cx);
        self.note_doc_edited(doc_id, cx);
        cx.notify();
    }

    fn mark_find_dirty(&mut self) {
        if let Some(find) = self.find.as_mut() {
            find.dirty = true;
        }
    }

    pub(crate) fn on_editor_notify(&mut self, entity: &Entity<EditorState>, cx: &mut Context<Self>) {
        let Some(active_id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc(active_id) else {
            return;
        };
        if doc.editor.state().entity_id() != entity.entity_id() {
            return;
        }
        let (line, column) = doc.editor.cursor_position(cx);
        if self.cursor_cache != Some((active_id, line, column)) {
            self.cursor_cache = Some((active_id, line, column));
            cx.notify();
        }
    }

    pub(crate) fn activate_new_doc(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.active = Some(id);
        self.cursor_cache = None;
        editor_area::ensure_active_tab_visible(self, window);
        self.focus_doc(id, window, cx);
        self.maybe_run_pending_reveal(id, window, cx);
        // 新打开的文档同步会话级开关（专注 / 打字机模式）。
        if self.focus_mode || self.typewriter_mode {
            let (focus, typewriter) = (self.focus_mode, self.typewriter_mode);
            if let Some(view) = self.workspace.doc(id).and_then(|doc| doc.editor.markdown_view()) {
                view.update(cx, |view, cx| {
                    if focus {
                        view.set_focus_mode(true, cx);
                    }
                    if typewriter {
                        view.set_typewriter_mode(true, cx);
                    }
                });
            }
        }
        self.refresh_menus(window, cx);
        self.update_session(cx);
        cx.notify();
    }

    pub(crate) fn activate_doc(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.doc(id).is_none() {
            return;
        }
        if self.workspace.active == Some(id) {
            editor_area::ensure_active_tab_visible(self, window);
            self.focus_doc(id, window, cx);
            self.maybe_run_pending_reveal(id, window, cx);
            self.refresh_menus(window, cx);
            return;
        }
        self.workspace.active = Some(id);
        self.cursor_cache = None;
        editor_area::ensure_active_tab_visible(self, window);
        self.focus_doc(id, window, cx);
        self.maybe_run_pending_reveal(id, window, cx);
        self.refresh_menus(window, cx);
        self.update_session(cx);
        cx.notify();
    }

    pub(crate) fn focus_doc(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let editor = doc.editor.clone();
        window.defer(cx, move |window, cx| {
            editor.focus(window, cx);
        });
    }

    /// 切换当前 Markdown 文档的所见即所得 / 源码模式。
    pub(crate) fn toggle_source_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc_mut(id) else {
            return;
        };
        if doc.editor.toggle_mode(window, cx) {
            self.cursor_cache = None;
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn on_toggle_source_mode(
        &mut self,
        _: &ToggleSourceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_source_mode(window, cx);
    }

    pub(crate) fn focus_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.focus_handle.clone();
        window.defer(cx, move |window, cx| {
            handle.focus(window, cx);
        });
    }

    /// 段落 › 表格 › 插入表格…：在活动 Markdown 文档打开网格选择器。
    pub(crate) fn insert_table_in_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.workspace.active_doc() else {
            return;
        };
        let Some(view) = active.editor.markdown_view() else {
            return;
        };
        view.update(cx, |view, cx| view.open_insert_table_grid(cx));
        let _ = window;
    }

    // ---- 段落菜单 ----

    /// 在活动文档上执行段落菜单命令（仅所见即所得）。
    pub(crate) fn run_paragraph_in_active(
        &mut self,
        command: ParagraphCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(doc) = self.workspace.doc_mut(id) else {
            return;
        };
        if doc.editor.run_paragraph_command(command, window, cx) {
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    // ---- 侧边栏面板（文件树 / 大纲） ----

    /// 切换侧边栏面板：已是当前面板且可见时关闭侧边栏，否则打开并选中面板。
    pub(crate) fn set_sidebar_panel(
        &mut self,
        panel: SidePanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.sidebar_visible && self.workspace.sidebar_panel == panel {
            self.workspace.sidebar_visible = false;
        } else {
            self.workspace.sidebar_visible = true;
            self.workspace.sidebar_panel = panel;
        }
        // 手动切换侧边栏：设置跟随当前状态（丢弃偏好设置的覆盖值）。
        self.sidebar_visible_override = None;
        self.persist_settings(window, cx);
        self.refresh_menus(window, cx);
        self.update_session(cx);
        cx.notify();
    }

    /// ⌃⌘1 / 显示 › 大纲：打开侧边栏并显示大纲面板。
    pub(crate) fn show_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = !self.workspace.sidebar_visible
            || self.workspace.sidebar_panel != SidePanel::Outline;
        if changed {
            self.workspace.sidebar_visible = true;
            self.workspace.sidebar_panel = SidePanel::Outline;
            self.persist_settings(window, cx);
        }
        self.refresh_menus(window, cx);
        cx.notify();
    }

    /// 大纲面板数据：标题列表、当前标题、或不可用提示。
    pub(crate) fn outline_data(&self, cx: &App) -> side_bar::OutlineData {
        let Some(active) = self.workspace.active_doc() else {
            return side_bar::OutlineData {
                items: Vec::new(),
                current: None,
                unavailable: Some("切换到所见即所得模式后可用"),
            };
        };
        match active.editor.outline(cx) {
            Some((items, current)) => side_bar::OutlineData {
                items,
                current,
                unavailable: None,
            },
            None => side_bar::OutlineData {
                items: Vec::new(),
                current: None,
                unavailable: Some("切换到所见即所得模式后可用"),
            },
        }
    }

    /// 点击大纲项：滚动到该标题并让光标落在标题文字开头。
    pub(crate) fn reveal_outline_item(
        &mut self,
        block_id: BlockId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.workspace.active else {
            return;
        };
        let Some(view) = self.workspace.doc(id).and_then(|doc| doc.editor.markdown_view()) else {
            return;
        };
        view.update(cx, |view, cx| view.reveal_heading(block_id, window, cx));
        cx.notify();
    }

    // ---- 字数统计面板 ----

    pub(crate) fn toggle_word_count_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.word_count_panel = !self.word_count_panel;
        if !self.word_count_panel {
            self.restore_editor_focus(window, cx);
        }
        self.refresh_menus(window, cx);
        cx.notify();
    }

    fn close_word_count_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.word_count_panel {
            self.word_count_panel = false;
            self.restore_editor_focus(window, cx);
            self.refresh_menus(window, cx);
            cx.notify();
        }
    }

    // ---- 编辑器缩放 ----

    /// 缩放系数调整：0 = 恢复 1.0，正数放大 ×1.1，负数缩小 ÷1.1；持久化并同步所有视图。
    pub(crate) fn zoom_editor(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = crate::shell::editor_zoom();
        let next = match direction {
            0 => 1.0,
            d if d > 0 => current * crate::shell::EDITOR_ZOOM_STEP,
            _ => current / crate::shell::EDITOR_ZOOM_STEP,
        };
        crate::shell::set_editor_zoom(next);
        let editors: Vec<crate::editor::EditorHandle> = self
            .workspace
            .docs
            .iter()
            .map(|doc| doc.editor.clone())
            .collect();
        for editor in editors {
            editor.on_editor_zoom_changed(cx);
        }
        self.persist_settings_snapshot(cx);
        let _ = window;
        cx.notify();
    }

    // ---- 关闭标签 / 退出 ----

    pub(crate) fn request_close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspace.active {
            self.request_close_tab(id, window, cx);
        }
    }

    pub(crate) fn request_close_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        if doc.dirty {
            self.show_unsaved_dialog(id, CloseRequest::Tab(id), window, cx);
        } else {
            self.close_doc(id, window, cx);
        }
    }

    pub(crate) fn close_doc(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.workspace.docs.iter().position(|doc| doc.id == id) else {
            return;
        };
        let was_active = self.workspace.active == Some(id);
        let next_active = if was_active {
            self.workspace
                .docs
                .get(index + 1)
                .map(|doc| doc.id)
                .or_else(|| index.checked_sub(1).and_then(|prev| self.workspace.docs.get(prev)).map(|doc| doc.id))
        } else {
            self.workspace.active
        };
        self.workspace.docs.remove(index);
        self.subscriptions.remove(&id);
        if was_active {
            self.workspace.active = next_active;
            self.cursor_cache = None;
            if let Some(next) = next_active {
                editor_area::ensure_active_tab_visible(self, window);
                self.focus_doc(next, window, cx);
            } else {
                self.focus_root(window, cx);
            }
        }
        self.refresh_menus(window, cx);
        self.update_session(cx);
        cx.notify();
    }

    pub(crate) fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_app_quit(window, cx);
    }

    /// 新建窗口 ⇧⌘N：继承当前窗口打开的文件夹，带一个新的未命名文档；
    /// 位置相对当前窗口向右下错开 24px（级联），越出屏幕时拉回；新窗口获得焦点。
    /// 后台测试模式：窗口放在所有显示器之外，不级联、不拉回屏幕、不取焦点。
    pub(crate) fn new_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.workspace.root.clone();
        let bounds = if bgtest::enabled() {
            bgtest::window_bounds(window.window_bounds().get_bounds(), cx)
        } else {
            let bounds = state::cascaded_bounds(window.window_bounds().get_bounds());
            WindowBounds::Windowed(
                state::main_screen_bounds(cx)
                    .map(|screen| state::clamp_to_screen(bounds, screen))
                    .unwrap_or(bounds),
            )
        };
        let task = gpui_kit::open_window(
            app_window_options(bounds),
            cx,
            |window, cx| cx.new(|cx| Workbench::new_extra(window, cx)),
        );
        cx.spawn_in(window, async move |_weak, cx| {
            let Ok((handle, _view)) = task.await else {
                return;
            };
            let _ = cx.update(|_window, cx| {
                state::update_workbench(handle, cx, |this, window, cx| {
                    if let Some(root) = root.clone() {
                        this.set_workspace_root(root, window, cx);
                    }
                    this.new_untitled(window, cx);
                });
            });
        })
        .detach();
    }

    /// 关闭窗口 ⇧⌘W：逐个处理本窗口未保存文档（未保存对话框）后关窗；
    /// 这是最后一个窗口时等同现有的「关闭窗口 = 退出」流程。
    pub(crate) fn request_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.workspace.docs.iter().map(|doc| doc.id).collect();
        self.continue_close(CloseRequest::CloseWindow(ids), window, cx);
    }

    /// 测试钩子 / 开发辅助：把焦点循环到注册表里的下一个窗口。
    pub(crate) fn focus_next_window(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = state::next_window_after(self.window_handle, cx) else {
            return;
        };
        // 后台测试模式跳过激活：不抢前台。
        let _ = entry.handle.update(cx, |_, window, _cx| {
            if !bgtest::enabled() {
                window.activate_window();
            }
        });
    }

    /// 「窗口」菜单点击某个窗口：把它带到最前。
    pub(crate) fn focus_window(
        &mut self,
        action: &FocusWindowAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = state::find_window(cx, WindowId::from(action.window_id)) else {
            return;
        };
        // 后台测试模式跳过激活：不抢前台。
        let _ = entry.handle.update(cx, |_, window, _cx| {
            if !bgtest::enabled() {
                window.activate_window();
            }
        });
    }

    /// ⌘Q：收集全部窗口的全部未保存文档（按窗口创建顺序、窗口内按标签顺序），
    /// 依次弹出未保存对话框；任一步取消则中止退出。队列清空后统一写会话并退出。
    fn begin_app_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut queue = std::collections::VecDeque::new();
        for entry in state::live_windows(cx) {
            // 本窗口正在被更新（不能重入），直接读自己的文档；其余窗口跨窗口读。
            let ids = if entry.handle == self.window_handle {
                self.workspace
                    .docs
                    .iter()
                    .filter(|doc| doc.dirty)
                    .map(|doc| doc.id)
                    .collect::<Vec<u64>>()
            } else {
                state::window_dirty_doc_ids(entry.handle, cx).unwrap_or_default()
            };
            for id in ids {
                queue.push_back(state::QuitStep { window: entry.handle, doc: id });
            }
        }
        cx.global_mut::<AppState>().quit_queue = queue;
        self.pump_quit(window, cx);
    }

    /// 处理退出队列的下一个未保存文档；队列清空时统一写会话（clean: true）后退出。
    /// 对话框弹在文档所在窗口（必要时先把它带到前台）。
    pub(crate) fn pump_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = cx.global_mut::<AppState>().quit_queue.pop_front();
        let Some(step) = next else {
            // 队列清空：defer 到当前更新栈之外再写会话并退出（会话要汇总全部窗口）。
            cx.defer(|cx| {
                state::write_session_all(cx, None, true);
                cx.quit();
            });
            return;
        };
        if step.window == self.window_handle {
            // 本窗口：直接弹（避免重入自己的实体借用）。
            if self.workspace.doc(step.doc).is_some_and(|doc| doc.dirty) {
                // 后台测试模式跳过激活：对话框在屏幕外窗口里，靠状态核对验证。
                if !bgtest::enabled() {
                    window.activate_window();
                }
                self.show_unsaved_dialog(step.doc, CloseRequest::Quit, window, cx);
            } else {
                self.pump_quit(window, cx);
            }
        } else {
            let ok = state::update_workbench(step.window, cx, |this, window, cx| {
                if this.workspace.doc(step.doc).is_some_and(|doc| doc.dirty) {
                    // 后台测试模式跳过激活：不抢前台。
                    if !bgtest::enabled() {
                        window.activate_window();
                    }
                    this.show_unsaved_dialog(step.doc, CloseRequest::Quit, window, cx);
                } else {
                    this.pump_quit(window, cx);
                }
            });
            if ok.is_none() {
                // 窗口已经关闭：跳过这一步继续。
                self.pump_quit(window, cx);
            }
        }
    }

    pub(crate) fn continue_close(
        &mut self,
        request: CloseRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            CloseRequest::Tab(id) => self.close_doc(id, window, cx),
            CloseRequest::CloseMany(ids) => {
                let existing: Vec<u64> = ids
                    .into_iter()
                    .filter(|id| self.workspace.doc(*id).is_some())
                    .collect();
                if let Some(dirty_id) = existing
                    .iter()
                    .copied()
                    .find(|id| self.workspace.doc(*id).is_some_and(|doc| doc.dirty))
                {
                    self.show_unsaved_dialog(
                        dirty_id,
                        CloseRequest::CloseMany(existing),
                        window,
                        cx,
                    );
                    return;
                }
                for id in existing {
                    self.close_doc(id, window, cx);
                }
            }
            CloseRequest::CloseWindow(ids) => {
                let existing: Vec<u64> = ids
                    .into_iter()
                    .filter(|id| self.workspace.doc(*id).is_some())
                    .collect();
                if let Some(dirty_id) = existing
                    .iter()
                    .copied()
                    .find(|id| self.workspace.doc(*id).is_some_and(|doc| doc.dirty))
                {
                    self.show_unsaved_dialog(
                        dirty_id,
                        CloseRequest::CloseWindow(existing),
                        window,
                        cx,
                    );
                    return;
                }
                // 全部处理完：写会话（不含本窗口）后关闭窗口；最后一个窗口关闭时
                // 由 QuitMode::LastWindowClosed 结束进程。
                self.close_window_now(window, cx);
            }
            // 退出队列里的下一个未保存文档（保存 / 不保存之后回到这里继续）。
            CloseRequest::Quit => self.pump_quit(window, cx),
        }
    }

    /// 关闭本窗口：写会话（clean: true，不含本窗口）与设置，然后移除窗口。
    /// 最后一个窗口关闭时由 QuitMode::LastWindowClosed 结束进程（on_app_quit
    /// 里的设置持久化随退出执行）。
    fn close_window_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.last_window_bounds = Some(window.window_bounds());
        self.persist_settings_snapshot(cx);
        // 同步写会话（不含本窗口；读其它窗口不会重入自己），
        // 然后关闭窗口；最后一个窗口关闭时由 QuitMode::LastWindowClosed 结束进程。
        state::write_session_all(cx, Some(self.window_handle), true);
        window.remove_window();
    }

    pub(crate) fn handle_window_should_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let dirty_ids: Vec<u64> = self
            .workspace
            .docs
            .iter()
            .filter(|doc| doc.dirty)
            .map(|doc| doc.id)
            .collect();
        if !dirty_ids.is_empty() {
            // 红色关闭按钮只关本窗口：逐个处理未保存文档后再关窗。
            self.continue_close(CloseRequest::CloseWindow(dirty_ids), window, cx);
            false
        } else {
            // 先写会话（clean: true，不含本窗口）与设置；随后由平台关闭窗口，
            // 最后一个窗口关闭时由 QuitMode::LastWindowClosed 结束进程。
            self.last_window_bounds = Some(window.window_bounds());
            self.persist_settings_snapshot(cx);
            state::write_session_all(cx, Some(self.window_handle), true);
            true
        }
    }

    /// 非 mac 自绘关闭按钮（Linux 点击路径；Windows 的关闭钮由系统
    /// HTCLOSE 命中测试转发到 on_should_close，不经过这里）：
    /// 与 macOS 红绿灯 / 系统关窗请求完全同一流程（未保存对话框 → 写会话 → 关窗）。
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn handle_close_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_window_should_close(window, cx) {
            window.remove_window();
        }
    }

    pub(crate) fn show_unsaved_dialog(
        &mut self,
        doc_id: u64,
        request: CloseRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.workspace.doc(doc_id) else {
            return;
        };
        let name = doc.title();
        let entity = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let palette = theme::palette(cx);
            let save_this = entity.clone();
            let discard_this = entity.clone();
            let cancel_this = entity.clone();
            let save_request = request.clone();
            let discard_request = request.clone();
            let cancel_request = request.clone();
            dialog
                .title("未保存的更改")
                .bg(palette.elevated)
                .overlay_closable(false)
                .child(
                    div()
                        .text_color(palette.fg_secondary)
                        .child(format!(
                            "要保存对“{name}”的更改吗？如果不保存，您的更改将丢失。"
                        )),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("unsaved-cancel")
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    // 取消 = 中止当前流程；退出流程要清空全局队列。
                                    let _ = cancel_this.update(cx, |this, cx| {
                                        this.on_unsaved_cancelled(cancel_request.clone(), cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("unsaved-discard")
                                .label("不保存")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = discard_this.update(cx, |this, cx| {
                                        this.on_unsaved_discard(
                                            doc_id,
                                            discard_request.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            Button::new("unsaved-save")
                                .primary()
                                .label("保存")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = save_this.update(cx, |this, cx| {
                                        this.on_unsaved_save(doc_id, save_request.clone(), window, cx);
                                    });
                                }),
                        ),
                )
        });
    }

    pub(crate) fn on_unsaved_save(
        &mut self,
        doc_id: u64,
        request: CloseRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let after = match request {
            CloseRequest::Tab(id) if id == doc_id => AfterSave::CloseTab(doc_id),
            CloseRequest::CloseMany(_) => AfterSave::ContinueClose(request),
            CloseRequest::CloseWindow(_) => AfterSave::ContinueClose(request),
            CloseRequest::Quit => AfterSave::ContinueClose(CloseRequest::Quit),
            _ => AfterSave::None,
        };
        self.save_doc(doc_id, after, window, cx);
    }

    /// 未保存对话框点「取消」：退出流程清空全局队列中止退出；其余流程无动作。
    pub(crate) fn on_unsaved_cancelled(&mut self, request: CloseRequest, cx: &mut Context<Self>) {
        if matches!(request, CloseRequest::Quit) {
            cx.global_mut::<AppState>().quit_queue.clear();
        }
    }

    pub(crate) fn on_unsaved_discard(
        &mut self,
        doc_id: u64,
        request: CloseRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 「不保存」：丢弃内容并删除对应崩溃快照。
        self.delete_doc_snapshot(doc_id, cx);
        match request {
            CloseRequest::Tab(id) => self.close_doc(id, window, cx),
            CloseRequest::CloseMany(mut ids) => {
                if let Some(doc) = self.workspace.doc_mut(doc_id) {
                    doc.dirty = false;
                }
                self.close_doc(doc_id, window, cx);
                ids.retain(|id| *id != doc_id);
                self.continue_close(CloseRequest::CloseMany(ids), window, cx);
            }
            CloseRequest::CloseWindow(mut ids) => {
                if let Some(doc) = self.workspace.doc_mut(doc_id) {
                    doc.dirty = false;
                }
                self.close_doc(doc_id, window, cx);
                ids.retain(|id| *id != doc_id);
                self.continue_close(CloseRequest::CloseWindow(ids), window, cx);
            }
            CloseRequest::Quit => {
                if let Some(doc) = self.workspace.doc_mut(doc_id) {
                    doc.dirty = false;
                }
                self.continue_close(CloseRequest::Quit, window, cx);
            }
        }
    }

    // ---- 保存 ----

    pub(crate) fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspace.active {
            self.save_doc(id, AfterSave::None, window, cx);
        }
    }

    pub(crate) fn save_active_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspace.active {
            self.prompt_save_as(id, AfterSave::None, window, cx);
        }
    }

    // ---- 自动保存 ----

    /// 文档发生修改：记录时间（延迟触发的判定基准）并排程延迟保存。
    fn note_doc_edited(&mut self, doc_id: u64, cx: &mut Context<Self>) {
        self.last_doc_edit.insert(doc_id, Instant::now());
        self.schedule_auto_save(cx);
    }

    /// 排程延迟自动保存：停止输入 `auto_save_delay_ms` 毫秒后触发一次检查。
    /// 已排程时跳过（到点检查后如有仍在输入的文档会再次排程）。
    fn schedule_auto_save(&mut self, cx: &mut Context<Self>) {
        let delay_ms = cx.global::<AppState>().settings.auto_save_delay_ms;
        if delay_ms == 0 || self.auto_save_scheduled || self.restoring {
            return;
        }
        let has_candidate = self.workspace.docs.iter().any(|doc| {
            doc.dirty && doc.path.is_some() && self.last_doc_edit.contains_key(&doc.id)
        });
        if !has_candidate {
            return;
        }
        self.auto_save_scheduled = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.auto_save_scheduled = false;
                this.auto_save_tick(window, cx);
            });
        })
        .detach();
    }

    /// 延迟保存到点：收集停止输入已超过延迟的有路径未保存文档，走保存检查流程；
    /// 还有未到延迟的文档则继续排程。
    fn auto_save_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let delay_ms = cx.global::<AppState>().settings.auto_save_delay_ms;
        if delay_ms == 0 {
            return;
        }
        let delay = Duration::from_millis(delay_ms);
        let now = Instant::now();
        let mut due: Vec<(u64, PathBuf)> = Vec::new();
        let mut pending = false;
        for doc in &self.workspace.docs {
            if !doc.dirty {
                continue;
            }
            let Some(path) = doc.path.clone() else {
                continue;
            };
            match self.last_doc_edit.get(&doc.id) {
                Some(last) if auto_save::delay_elapsed(*last, delay, now) => {
                    due.push((doc.id, path));
                }
                Some(_) => pending = true,
                None => {}
            }
        }
        if pending {
            self.schedule_auto_save(cx);
        }
        if due.is_empty() {
            return;
        }
        self.auto_save_write_docs(due, window, cx);
    }

    /// 窗口失焦 / 应用失活（含 ⌃⌥⇧Q 测试钩子）时的自动保存：
    /// `auto_save_on_blur` 开启时保存本窗口全部有路径的未保存文档。
    /// 多窗口下每个窗口只保存自己的文档；应用失活时各窗口的失焦回调都会触发。
    fn auto_save_on_window_deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.global::<AppState>().settings.auto_save_on_blur {
            return;
        }
        if self.restoring {
            return;
        }
        let due: Vec<(u64, PathBuf)> = self
            .workspace
            .docs
            .iter()
            .filter(|doc| doc.dirty)
            .filter_map(|doc| doc.path.clone().map(|path| (doc.id, path)))
            .collect();
        if due.is_empty() {
            return;
        }
        self.auto_save_write_docs(due, window, cx);
    }

    /// 自动保存的落盘路径：先在后台线程做可写检测与外部修改冲突检测
    /// （磁盘内容 ≠ 保存态内容即冲突，判定口径与既有外部修改处理一致），
    /// 通过后才走现有保存流程 `write_doc`（后台写盘、保存成功删快照、
    /// 状态与菜单同步）。只读 / 文件消失只提示一次，不弹错误对话框；
    /// 冲突静默跳过、保持未保存状态（外部修改本身已有提示）。
    fn auto_save_write_docs(
        &mut self,
        due: Vec<(u64, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let checks = cx
                .background_spawn(async move {
                    due.into_iter()
                        .map(|(id, path)| {
                            let meta = std::fs::metadata(&path).ok();
                            let disk =
                                document::load_text_file(&path).ok().map(|loaded| loaded.text);
                            (id, path, meta, disk)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (id, path, meta, disk) in checks {
                    let (title, dirty, conflict, unwritable) = {
                        let Some(doc) = this.workspace.doc(id) else {
                            continue;
                        };
                        if doc.path.as_deref() != Some(path.as_path()) {
                            continue;
                        }
                        let unwritable = auto_save::unwritable(meta.as_ref());
                        let conflict = disk
                            .as_deref()
                            .map(|disk| auto_save::disk_conflicts(&doc.saved_text, disk))
                            .unwrap_or(false);
                        (doc.title(), doc.dirty, conflict, unwritable)
                    };
                    if !auto_save::should_save(true, dirty, conflict, unwritable) {
                        if conflict {
                            log::info!(
                                "自动保存跳过「{title}」：文件在磁盘上被外部修改（保持未保存状态）"
                            );
                        }
                        if unwritable && !this.auto_save_warned.contains(&id) {
                            this.auto_save_warned.insert(id);
                            window.push_notification(
                                Notification::warning(format!(
                                    "自动保存跳过「{title}」：文件只读或已不存在"
                                ))
                                .title("自动保存"),
                                cx,
                            );
                        }
                        continue;
                    }
                    this.auto_save_warned.remove(&id);
                    this.write_doc(id, None, AfterSave::None, window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn save_doc(
        &mut self,
        id: u64,
        after: AfterSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        if doc.path.is_some() {
            self.write_doc(id, None, after, window, cx);
        } else {
            self.prompt_save_as(id, after, window, cx);
        }
    }

    pub(crate) fn prompt_save_as(
        &mut self,
        id: u64,
        after: AfterSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let directory = doc
            .path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace.root.clone())
            .or_else(dirs::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = match &doc.path {
            Some(_) => doc.title(),
            None => format!("{}.md", doc.title()),
        };
        // 测试钩子（仅 debug 构建）：直接另存到指定路径，跳过系统保存面板。
        if cfg!(debug_assertions)
            && let Ok(path) = std::env::var("PD_EDITOR_TEST_SAVE_AS_PATH")
        {
            self.write_doc(id, Some(PathBuf::from(path)), after, window, cx);
            return;
        }
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let result = receiver.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(path))) => {
                    let path = normalize_path(&path);
                    this.write_doc(id, Some(path), after, window, cx);
                }
                Ok(Ok(None)) => {
                    if matches!(after, AfterSave::SaveAllNext) {
                        this.abort_save_all_step(id, window, cx);
                    }
                }
                Ok(Err(err)) => {
                    window.push_notification(
                        Notification::error(format!("无法打开保存对话框：{err}")),
                        cx,
                    );
                    if matches!(after, AfterSave::SaveAllNext) {
                        this.abort_save_all_step(id, window, cx);
                    }
                }
                Err(_) => {
                    if matches!(after, AfterSave::SaveAllNext) {
                        this.abort_save_all_step(id, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn abort_save_all_step(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.save_all_queue.retain(|queued| *queued != id);
        self.continue_save_all(window, cx);
    }

    pub(crate) fn write_doc(
        &mut self,
        id: u64,
        new_path: Option<PathBuf>,
        after: AfterSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let Some(path) = new_path.clone().or_else(|| doc.path.clone()) else {
            return;
        };
        // 导入文档首次另存为：先把媒体移到 <保存目录>/<文档名>.assets/ 并重写引用，
        // 之后写入磁盘的就是重写后的正文（失败则保留临时目录并提示，正文不变）。
        let needs_media_move = new_path.is_some()
            && self
                .workspace
                .doc(id)
                .is_some_and(|doc| doc.import_media.is_some());
        if needs_media_move {
            self.relocate_import_media(id, &path, window, cx);
        }
        // 保存前先记住旧标识（另存为会改路径，未命名文档保存后标识从 u-* 变为 p-*）。
        let Some(doc) = self.workspace.doc(id) else {
            return;
        };
        let old_key = session::doc_key(doc.path.as_deref(), doc.untitled_name.as_deref());
        let text = doc.editor.text(cx);
        let line_endings = doc.line_endings;
        let write_path = path.clone();
        let text_for_task = text.clone();
        let this = cx.entity();
        cx.spawn_in(window, async move |_weak, cx| {
            let (result, text) = cx
                .background_spawn(async move {
                    let encoded = line_endings.encode(&text_for_task);
                    let result = std::fs::write(&write_path, encoded).map_err(|err| err.to_string());
                    (result, text_for_task)
                })
                .await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    // 保存成功：删除保存前标识（及另存为新路径标识）的崩溃快照。
                    this.remove_snapshot_by_key(&old_key, cx);
                    let current_text = this
                        .workspace
                        .doc(id)
                        .map(|doc| doc.editor.text(cx))
                        .unwrap_or_default();
                    let mut saved_as_new_path = false;
                    let mut kind_changed = false;
                    if let Some(doc) = this.workspace.doc_mut(id) {
                        if let Some(path) = new_path.clone()
                            && doc.path.as_deref() != Some(path.as_path())
                        {
                            doc.path = Some(path);
                            saved_as_new_path = true;
                        }
                        if let Some(kind) = doc.path.as_deref().map(DocKind::from_path)
                            && kind != doc.kind
                        {
                            doc.kind = kind;
                            kind_changed = true;
                        }
                        doc.untitled_name = None;
                        doc.saved_text = text;
                        doc.dirty = current_text != doc.saved_text;
                        doc.word_count = document::count_words(&current_text);
                    }
                    let _ = kind_changed;
                    if saved_as_new_path {
                        let new_key = session::doc_key(new_path.as_deref(), None);
                        this.remove_snapshot_by_key(&new_key, cx);
                    }
                    let mut converted_to_markdown = false;
                    let mut language_changed = false;
                    if saved_as_new_path
                        && let Some(language) = this
                            .workspace
                            .doc(id)
                            .map(|doc| language_for_path(doc.path.as_deref()))
                        && let Some(doc) = this.workspace.doc_mut(id)
                        && doc.editor.language_name() != language.display
                    {
                        converted_to_markdown = language.id == "markdown";
                        language_changed = true;
                        doc.editor.set_language(language, window, cx);
                    }
                    if converted_to_markdown
                        && let Some(view) = this
                            .workspace
                            .doc(id)
                            .and_then(|doc| doc.editor.markdown_view())
                    {
                        this.subscribe_markdown_view(id, &view, cx);
                    }
                    if language_changed {
                        this.focus_doc(id, window, cx);
                    }
                    if saved_as_new_path {
                        let doc_dir = this
                            .workspace
                            .doc(id)
                            .and_then(|doc| doc.path.as_ref())
                            .and_then(|path| path.parent().map(Path::to_path_buf));
                        if let Some(doc) = this.workspace.doc(id) {
                            doc.editor.set_doc_dir(doc_dir, cx);
                        }
                    }
                    if saved_as_new_path {
                        if this.workspace.root.is_none() {
                            if let Some(parent) = this
                                .workspace
                                .doc(id)
                                .and_then(|doc| doc.path.as_ref())
                                .and_then(|path| path.parent())
                                .map(Path::to_path_buf)
                            {
                                this.set_workspace_root(parent, window, cx);
                            }
                        } else {
                            this.refresh_explorer(window, cx);
                        }
                        if let Some(path) = this.workspace.doc(id).and_then(|doc| doc.path.clone()) {
                            this.record_recent_file(&path, cx);
                        }
                    }
                    this.refresh_menus(window, cx);
                    cx.notify();
                    match after {
                        AfterSave::None => {}
                        AfterSave::CloseTab(tab_id) => {
                            if tab_id == id {
                                this.close_doc(tab_id, window, cx);
                            }
                        }
                        AfterSave::ContinueClose(request) => {
                            this.continue_close(request, window, cx);
                        }
                        AfterSave::SaveAllNext => {
                            this.abort_save_all_step(id, window, cx);
                        }
                    }
                }
                Err(err) => {
                    window.push_notification(
                        Notification::error(format!("保存失败：{err}")).title("保存文件"),
                        cx,
                    );
                    if matches!(after, AfterSave::SaveAllNext) {
                        this.abort_save_all_step(id, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    // ---- 侧边栏拖拽 ----

    pub(crate) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.sidebar_visible = !self.workspace.sidebar_visible;
        if !self.workspace.sidebar_visible {
            self.sidebar_drag = None;
        }
        // 手动切换侧边栏：设置跟随当前状态（丢弃偏好设置的覆盖值）。
        self.sidebar_visible_override = None;
        self.persist_settings(window, cx);
        self.refresh_menus(window, cx);
        self.update_session(cx);
        cx.notify();
    }

    pub(crate) fn on_resize_handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.click_count == 2 {
            self.sidebar_drag = None;
            if (self.workspace.sidebar_width - SIDEBAR_DEFAULT_WIDTH).abs() > 0.01 {
                self.workspace.sidebar_width = SIDEBAR_DEFAULT_WIDTH;
                self.persist_settings(window, cx);
                cx.notify();
            }
            return;
        }
        self.sidebar_drag = Some((event.position.x.as_f32(), self.workspace.sidebar_width));
    }

    pub(crate) fn on_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_width)) = self.sidebar_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.sidebar_drag = None;
            self.persist_settings(window, cx);
            return;
        }
        let next = (start_width + (event.position.x.as_f32() - start_x))
            .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
        if (next - self.workspace.sidebar_width).abs() > 0.01 {
            self.workspace.sidebar_width = next;
            cx.notify();
        }
    }

    pub(crate) fn on_root_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_drag.take().is_some() {
            self.persist_settings(window, cx);
        }
    }

    // ---- 文件拖放 ----

    pub(crate) fn on_external_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths.paths() {
            if path.is_dir() {
                self.set_workspace_root(path.clone(), window, cx);
            } else {
                self.open_path(path.clone(), window, cx);
            }
        }
    }

    // ---- 帮助 ----

    pub(crate) fn show_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        log::debug!("about dialog opened");
        window.open_dialog(cx, |dialog, _, cx| {
            let palette = theme::palette(cx);
            dialog
                .title("关于 PdEditor")
                .bg(palette.elevated)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_SM))
                        .text_color(palette.fg_secondary)
                        .child("PdEditor 0.1.0")
                        .child("一个克制、快速的 Markdown 所见即所得编辑器。")
                        .child("基于 Rust 与 gpui-kit（GPUI 0.3）构建。"),
                )
                .footer(DialogFooter::new().child(
                    Button::new("about-close")
                        .primary()
                        .label("好的")
                        .on_click(|_, window, cx| {
                            window.close_dialog(cx);
                        }),
                ))
        });
    }

    // ---- 偏好设置（⌘,） ----

    /// ⌘, / 菜单「偏好设置…」：打开浮层；已打开时关闭。
    pub(crate) fn toggle_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.is_some() {
            self.close_prefs(window, cx);
        } else {
            self.open_prefs(window, cx);
        }
    }

    pub(crate) fn open_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.is_some() {
            return;
        }
        // 关闭其他浮层，避免按键归属含糊（⌘, 不与快速打开 / 查找栏 / 命令面板叠加）。
        if self.quick_open.is_some() {
            self.close_quick_open(window, cx);
        }
        if self.find.is_some() {
            self.close_find_bar(window, cx);
        }
        if self.palette.is_some() {
            self.close_command_palette(window, cx);
        }
        self.tabs_dropdown = false;

        let image_value = cx.global::<AppState>().settings.image_folder.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("例如 ./${filename}.assets")
        });
        input.update(cx, |state, cx| state.set_value(&image_value, window, cx));
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, _input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_image_commit(window, cx);
                }
            },
        );
        let custom_name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("菜单项名称")
        });
        let custom_ext_input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("如 docx（可留空）")
        });
        let custom_command_input = cx.new(|cx| {
            InputState::new(window, cx)
                .context_menu(false)
                .placeholder("命令行，支持 ${outputPath} ${filename} ${docDir}")
        });
        let focus = cx.focus_handle();
        self.prefs = Some(PrefsState {
            tab: PrefsTab::General,
            focus,
            image_input: input,
            image_error: None,
            image_commit_scheduled: false,
            image_generation: 0,
            custom_name_input,
            custom_ext_input,
            custom_command_input,
            _subs: vec![sub],
        });
        // 焦点必须离开编辑器：否则所见即所得视图的按键拦截器会在偏好设置打开期间
        // 继续处理 Enter / 打字等按键。延后把焦点落到浮层本体上。
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(prefs) = this.prefs.as_ref() {
                    let focus = prefs.focus.clone();
                    window.focus(&focus, cx);
                }
            });
        });
        cx.notify();
    }

    pub(crate) fn close_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.take().is_none() {
            return;
        }
        // 焦点回到编辑器，光标位置不变（编辑器只是失焦，没有被动过）。
        if self.workspace.active.is_some() {
            self.restore_editor_focus(window, cx);
        } else {
            self.focus_root(window, cx);
        }
        cx.notify();
    }

    /// 偏好设置浮层打开时的按键仲裁（所有拦截器里最先注册、最先执行）：
    /// - Esc / ⌘, / ⌘W 关闭浮层（⌘W 不会关掉后面的标签页）；
    /// - ⌘Q 放行给现有退出流程（未保存对话框由 kit 窗口层盖在浮层之上）；
    /// - kit 对话框打开期间全部放行（对话框在最上层，优先处理按键）；
    /// - 图片目录输入框聚焦时放行编辑按键，其余按键全部吞掉；
    /// - 焦点不在输入框时吞掉一切按键（Enter / ⌘数字 / F8 / 打字都不能落到文档）。
    fn handle_prefs_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(prefs) = self.prefs.as_ref() else {
            return false;
        };
        if window.has_active_dialog(cx) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        let cmd = if cx.platform_info().is_mac() {
            modifiers.platform
        } else {
            modifiers.control
        };
        if key == "escape" && !cmd {
            self.close_prefs(window, cx);
            return true;
        }
        if cmd && !modifiers.alt && !modifiers.shift && (key == "," || key == "w") {
            self.close_prefs(window, cx);
            return true;
        }
        // ⌘Q 仍走现有退出流程。
        if cmd && key == "q" {
            return false;
        }

        let input_focused = prefs
            .inputs()
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window));
        if input_focused {
            // 输入框编辑按键放行：普通字符（含 shift）、光标 / 删除、回车。
            let plain = !modifiers.platform
                && !modifiers.control
                && !modifiers.alt
                && !modifiers.function;
            if plain
                && (event.keystroke.key_char.is_some()
                    || matches!(
                        key,
                        "enter" | "backspace" | "delete" | "left" | "right" | "home" | "end"
                    ))
            {
                return false;
            }
            // 剪贴板与撤销交给输入框（⇧⌘Z 也属于撤销）。
            if cmd
                && !modifiers.alt
                && key == "z"
                || cmd && !modifiers.alt && !modifiers.shift && matches!(key, "c" | "v" | "x" | "a")
            {
                return false;
            }
            // 其余（⌘1、⌘B、⌘S、⌘F、F8…）一律吞掉。
            return true;
        }
        // 焦点不在输入框：吞掉所有按键。
        true
    }

    /// 图片目录输入防抖后校验并写入设置。
    fn schedule_image_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prefs) = self.prefs.as_mut() else {
            return;
        };
        if prefs.image_commit_scheduled {
            return;
        }
        prefs.image_commit_scheduled = true;
        prefs.image_generation += 1;
        let generation = prefs.image_generation;
        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    crate::shell::PREFS_IMAGE_DEBOUNCE_MS,
                ))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let Some(prefs) = this.prefs.as_mut() else {
                    return;
                };
                if prefs.image_generation != generation {
                    return;
                }
                prefs.image_commit_scheduled = false;
                this.commit_image_setting(cx);
            });
        })
        .detach();
    }

    /// 校验图片目录输入：合法才写设置（留空 = 回退 `assets`），不合法红字提示且不写入。
    fn commit_image_setting(&mut self, cx: &mut Context<Self>) {
        let Some(value) = self.prefs.as_ref().map(|prefs| {
            prefs.image_input.read(cx).value().trim().to_string()
        }) else {
            return;
        };
        if let Err(err) = images::validate_folder_setting(&value) {
            if let Some(prefs) = self.prefs.as_mut() {
                prefs.image_error = Some(err);
            }
            cx.notify();
            return;
        }
        cx.global_mut::<AppState>().settings.image_folder = (!value.is_empty()).then_some(value);
        if let Some(prefs) = self.prefs.as_mut() {
            prefs.image_error = None;
        }
        crate::settings::save(&cx.global::<AppState>().settings);
        cx.notify();
    }

    fn prefs_set_tab(
        &mut self,
        tab: PrefsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prefs) = self.prefs.as_mut() else {
            return;
        };
        if prefs.tab == tab {
            return;
        }
        prefs.tab = tab;
        // 图片页把焦点落进输入框，其余页回到浮层本体。
        let input = (tab == PrefsTab::Images).then(|| prefs.image_input.clone());
        let panel_focus = prefs.focus.clone();
        window.defer(cx, move |window, cx| {
            match input {
                Some(input) => input.update(cx, |state, cx| state.focus(window, cx)),
                None => window.focus(&panel_focus, cx),
            }
        });
        cx.notify();
    }

    /// 主题分段控件：圆形扩散转场的圆心 = 被点分段中心（点击事件的窗口坐标）。
    fn prefs_set_theme(
        &mut self,
        mode: theme::ThemeMode,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = cx.global::<ThemeState>().mode;
        if current == mode {
            return;
        }
        let origin = match event {
            ClickEvent::Mouse(click) => click.up.position,
            ClickEvent::Keyboard(click) => click.bounds.center(),
            ClickEvent::Touch(click) => click.position,
        };
        theme::toggle_theme(window, cx, origin);
        self.persist_settings(window, cx);
        cx.notify();
    }

    fn prefs_set_restore_session(&mut self, value: bool, cx: &mut Context<Self>) {
        cx.global_mut::<AppState>().settings.restore_session = value;
        crate::settings::save(&cx.global::<AppState>().settings);
        cx.notify();
    }

    /// 「停止输入后自动保存」开关：开 = 用当前步进器秒数（默认 2 秒）；
    /// 关 = 0（保持既有行为）。
    fn prefs_set_auto_save_delay_enabled(&mut self, value: bool, cx: &mut Context<Self>) {
        let global = cx.global_mut::<AppState>();
        let secs = if global.settings.auto_save_delay_ms == 0 {
            2
        } else {
            (global.settings.auto_save_delay_ms / 1000).clamp(1, 60)
        };
        global.settings.auto_save_delay_ms = if value { secs * 1000 } else { 0 };
        crate::settings::save(&global.settings);
        cx.notify();
    }

    /// 自动保存延迟秒数步进器（1–60 秒）：仅在开关打开时可调。
    fn prefs_step_auto_save_secs(&mut self, delta: isize, cx: &mut Context<Self>) {
        let global = cx.global_mut::<AppState>();
        if global.settings.auto_save_delay_ms == 0 {
            return;
        }
        let secs = (global.settings.auto_save_delay_ms / 1000) as isize;
        let secs = (secs + delta).clamp(1, 60) as u64;
        global.settings.auto_save_delay_ms = secs * 1000;
        crate::settings::save(&global.settings);
        cx.notify();
    }

    /// 「切换应用时自动保存」开关。
    fn prefs_set_auto_save_blur(&mut self, value: bool, cx: &mut Context<Self>) {
        cx.global_mut::<AppState>().settings.auto_save_on_blur = value;
        crate::settings::save(&cx.global::<AppState>().settings);
        cx.notify();
    }

    /// 「启动时显示侧边栏」：只写设置（下次启动生效），不改变当前窗口状态。
    /// 覆盖值让本会话后续的设置写入都保留这个选择。
    fn prefs_set_startup_sidebar(&mut self, value: bool, cx: &mut Context<Self>) {
        self.sidebar_visible_override = Some(value);
        cx.global_mut::<AppState>().settings.sidebar_visible = value;
        crate::settings::save(&cx.global::<AppState>().settings);
        cx.notify();
    }

    fn prefs_remove_recent(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        {
            let global = cx.global_mut::<AppState>();
            global
                .settings
                .recent_files
                .retain(|existing| existing != path);
            crate::settings::save(&global.settings);
        }
        self.refresh_menus(window, cx);
        cx.notify();
    }
}

/// 文件是否位于工作区根下且路径中没有隐藏组件（隐藏项不会出现在资源管理器）。
fn path_inside_visible_tree(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    !relative
        .components()
        .any(|component| component.as_os_str().to_string_lossy().starts_with('.'))
}

/// 移动文件：同卷直接 rename；跨卷（EXDEV）复制后删除原文件。
fn move_file(old: &Path, new: &Path) -> Result<(), String> {
    match std::fs::rename(old, new) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            std::fs::copy(old, new).map_err(|err| err.to_string())?;
            std::fs::remove_file(old).map_err(|err| err.to_string())?;
            Ok(())
        }
        Err(err) => Err(err.to_string()),
    }
}

fn is_cross_device(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(18) // EXDEV
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = err;
        false
    }
}

fn clipboard_timestamp() -> String {
    crate::timefmt::timestamp()
}

fn explorer_shortcut_action(action: MenuAction) -> Option<Box<dyn Action>> {    match action {
        MenuAction::Open => Some(Box::new(OpenEntry)),
        MenuAction::Rename => Some(Box::new(RenameEntry)),
        MenuAction::Delete => Some(Box::new(DeleteEntry)),
        MenuAction::OpenFile => Some(Box::new(OpenFile)),
        MenuAction::OpenFolder => Some(Box::new(OpenFolder)),
        _ => None,
    }
}

fn menu_target_path(target: &ExplorerMenuTarget) -> Option<PathBuf> {
    match target {
        ExplorerMenuTarget::File(path) | ExplorerMenuTarget::Folder(path) => Some(path.clone()),
        _ => None,
    }
}

/// 文件主名（不含扩展名）；没有可识别主名时回退完整文件名。
fn source_stem(path: &Path) -> String {
    path.file_stem()
        .or_else(|| path.file_name())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

// ---- 偏好设置浮层 UI ----

/// 偏好设置浮层：标题栏下方滑出（180ms），背后压暗；宽度 620、最高 80% 窗口，
/// 内容多时内部滚动。颜色全部取自当前调色板，主题切换时跟随换色。
impl Workbench {
    fn render_prefs(
        &self,
        window: &Window,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(prefs) = self.prefs.as_ref() else {
            return div().into_any_element();
        };
        let viewport = window.viewport_size();
        let max_panel_height = viewport.height.as_f32() * crate::shell::PREFS_MAX_HEIGHT_RATIO;
        let backdrop_alpha = if palette.is_dark { 0.45 } else { 0.28 };

        let tabs = div()
            .flex()
            .flex_row()
            .justify_center()
            .gap(px(4.))
            .px(px(12.))
            .py(px(10.))
            .border_b(px(DIVIDER))
            .border_color(palette.border)
            .children(PrefsTab::ALL.iter().enumerate().map(|(index, tab)| {
                let tab = *tab;
                let active = prefs.tab == tab;
                let icon = tab.icon();
                let label = tab.label();
                div()
                    .id(("prefs-tab", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(14.))
                    .py(px(6.))
                    .rounded(px(RADIUS))
                    .cursor_pointer()
                    .when(active, |el| el.bg(palette.selected_bg))
                    .hover(|style| style.bg(palette.hover_bg))
                    .aria_label(format!("偏好设置标签{}", label))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.prefs_set_tab(tab, window, cx);
                    }))
                    .test_support()
                    .child(
                        svg()
                            .path(icon.path())
                            .size(px(14.))
                            .text_color(if active {
                                palette.fg
                            } else {
                                palette.fg_muted
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(if active {
                                palette.fg
                            } else {
                                palette.fg_secondary
                            })
                            .child(label),
                    )
            }));

        let panel = div()
            .id("prefs-panel")
            .occlude()
            .track_focus(&prefs.focus)
            .flex()
            .flex_col()
            .w(px(crate::shell::PREFS_PANEL_WIDTH))
            .max_w(relative(0.92))
            .max_h(px(max_panel_height))
            .bg(palette.elevated)
            .border(px(DIVIDER))
            .border_color(palette.border)
            .rounded(px(RADIUS_LG))
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(tabs)
            .child(
                div()
                    .id("prefs-content")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(24.))
                    .py(px(14.))
                    .child(self.render_prefs_page(palette, cx)),
            );

        // 从标题栏下方滑出：透明度 + 轻微上移，180ms；系统开启「减弱动态效果」时
        // with_animation 直接渲染终态。
        let animated_panel = panel.with_animation(
            "prefs-panel-slide",
            Animation::new(std::time::Duration::from_millis(
                crate::shell::PREFS_OPEN_MS,
            ))
            .with_easing(quadratic),
            |panel, delta| panel.opacity(delta).top(px((1.0 - delta) * -20.0)),
        );
        let backdrop = div()
            .id("prefs-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0., 0., 0., backdrop_alpha))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_prefs(window, cx);
            }))
            .with_animation(
                "prefs-backdrop-fade",
                Animation::new(std::time::Duration::from_millis(
                    crate::shell::PREFS_OPEN_MS,
                )),
                |backdrop, delta| backdrop.opacity(delta),
            );

        div()
            .id("prefs-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .child(backdrop)
            .child(
                div()
                    .absolute()
                    .top(px(crate::shell::PREFS_PANEL_TOP))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(animated_panel),
            )
            .into_any_element()
    }

    fn render_prefs_page(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(prefs) = self.prefs.as_ref() else {
            return div().into_any_element();
        };
        match prefs.tab {
            PrefsTab::General => self.render_prefs_general(palette, cx),
            PrefsTab::Themes => self.render_prefs_themes(palette, cx),
            PrefsTab::Images => self.render_prefs_images(palette, cx),
            PrefsTab::Export => self.render_prefs_export(palette, cx),
            PrefsTab::Shortcuts => self.render_prefs_shortcuts(palette, cx),
            PrefsTab::About => self.render_prefs_about(palette, cx),
        }
    }

    fn render_prefs_general(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current_mode = cx.global::<ThemeState>().mode;
        let zoom = crate::shell::editor_zoom();
        let zoom_pct = format!("{}%", (zoom * 100.0).round() as i64);

        // 主题：浅色 / 深色 分段控件（macOS 系统设置风格）。
        let theme_control = div()
            .id("prefs-theme-segments")
            .flex()
            .flex_row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .children(
                [theme::ThemeMode::Light, theme::ThemeMode::Dark]
                    .iter()
                    .enumerate()
                    .map(|(index, mode)| {
                        let mode = *mode;
                        let active = mode == current_mode;
                        let label = match mode {
                            theme::ThemeMode::Light => "浅色",
                            theme::ThemeMode::Dark => "深色",
                        };
                        div()
                            .id(("prefs-theme-seg", index))
                            .px(px(16.))
                            .py(px(4.))
                            .rounded(px(RADIUS_SM))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(if active {
                                palette.fg
                            } else {
                                palette.fg_secondary
                            })
                            .when(active, |el| {
                                el.bg(palette.elevated)
                                    .border_1()
                                    .border_color(palette.border_strong)
                            })
                            .hover(|style| style.text_color(palette.fg))
                            .aria_label(format!("主题{}", label))
                            .on_click(cx.listener(
                                move |this, event: &ClickEvent, window, cx| {
                                    this.prefs_set_theme(mode, event, window, cx);
                                },
                            ))
                            .child(label)
                            .test_support()
                    }),
            );

        // 编辑器缩放步进器：− 数值 +，与 ⇧⌘= 同一步长，旁边「恢复 100%」。
        let zoom_control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(prefs_step_button(
                "prefs-zoom-out",
                "−",
                zoom > crate::shell::EDITOR_ZOOM_MIN + 0.001,
                palette,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.zoom_editor(-1, window, cx);
                }),
            ))
            .child(
                div()
                    .min_w(px(52.))
                    .text_center()
                    .font_family(crate::shell::mono_family())
                    .text_size(px(12.))
                    .text_color(palette.fg)
                    .child(zoom_pct),
            )
            .child(prefs_step_button(
                "prefs-zoom-in",
                "+",
                zoom < crate::shell::EDITOR_ZOOM_MAX - 0.001,
                palette,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.zoom_editor(1, window, cx);
                }),
            ))
            .child(
                Button::new("prefs-zoom-reset")
                    .label("恢复 100%")
                    .small()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.zoom_editor(0, window, cx);
                    })),
            );

        let restore_switch = Switch::new("prefs-restore-session")
            .checked(cx.global::<AppState>().settings.restore_session)
            .on_change(cx.listener(|this, checked: &bool, _window, cx| {
                this.prefs_set_restore_session(*checked, cx);
            }));

        // 自动保存：延迟开关 + 秒数步进器（1–60 秒，默认 2 秒）与失焦开关。
        let auto_save_ms = cx.global::<AppState>().settings.auto_save_delay_ms;
        let auto_save_secs = if auto_save_ms == 0 {
            2
        } else {
            auto_save_ms / 1000
        };
        let auto_save_step = |id: &'static str,
                              glyph: &'static str,
                              delta: isize,
                              aria: &'static str,
                              palette: &'static theme::Palette,
                              cx: &mut Context<Self>| {
            let enabled = cx.global::<AppState>().settings.auto_save_delay_ms > 0;
            div()
                .id(id)
                .aria_label(aria)
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(palette.border)
                .text_size(px(13.))
                .text_color(if enabled {
                    palette.fg_secondary
                } else {
                    palette.fg_faint
                })
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(|style| style.bg(palette.hover_bg).text_color(palette.fg))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.prefs_step_auto_save_secs(delta, cx);
                        }))
                })
                .child(glyph)
                .test_support()
        };
        let auto_save_delay_control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(Switch::new("prefs-auto-save-delay")
                .checked(auto_save_ms > 0)
                .on_change(cx.listener(|this, checked: &bool, _window, cx| {
                    this.prefs_set_auto_save_delay_enabled(*checked, cx);
                })))
            .child(auto_save_step(
                "prefs-auto-save-minus",
                "−",
                -1,
                "减少自动保存秒数",
                palette,
                cx,
            ))
            .child(
                div()
                    .min_w(px(44.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(if auto_save_ms > 0 {
                        palette.fg
                    } else {
                        palette.fg_muted
                    })
                    .child(format!("{auto_save_secs} 秒")),
            )
            .child(auto_save_step(
                "prefs-auto-save-plus",
                "+",
                1,
                "增加自动保存秒数",
                palette,
                cx,
            ));
        let auto_save_blur_switch = Switch::new("prefs-auto-save-blur")
            .checked(cx.global::<AppState>().settings.auto_save_on_blur)
            .on_change(cx.listener(|this, checked: &bool, _window, cx| {
                this.prefs_set_auto_save_blur(*checked, cx);
            }));

        let sidebar_switch = Switch::new("prefs-startup-sidebar")
            .checked(
                self.sidebar_visible_override
                    .unwrap_or(self.workspace.sidebar_visible),
            )
            .on_change(cx.listener(|this, checked: &bool, _window, cx| {
                this.prefs_set_startup_sidebar(*checked, cx);
            }));

        // 最近文件：最多 10 条，每条可移除，底部清除全部（与「文件 › 打开最近」同步）。
        let recent_rows: Vec<AnyElement> = cx
            .global::<AppState>()
            .settings
            .recent_files
            .iter()
            .take(10)
            .enumerate()
            .map(|(index, path)| {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                let dir = path
                    .parent()
                    .map(|parent| parent.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let remove_path = path.clone();
                div()
                    .id(("prefs-recent-row", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(RADIUS))
                    .hover(|style| style.bg(palette.hover_bg))
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(230.))
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(palette.fg)
                            .child(name),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(palette.fg_muted)
                            .child(dir),
                    )
                    .child(
                        div()
                            .id(("prefs-recent-remove", index))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .cursor_pointer()
                            .aria_label(format!("移除最近文件{}", remove_path.display()))
                            .hover(|style| style.bg(palette.selected_bg))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.prefs_remove_recent(&remove_path, window, cx);
                            }))
                            .child(
                                svg()
                                    .path(IconName::X.path())
                                    .size(px(11.))
                                    .text_color(palette.fg_muted),
                            )
                            .test_support(),
                    )
                    .into_any_element()
            })
            .collect();
        let recent_empty = cx.global::<AppState>().settings.recent_files.is_empty();
        let recent_section = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .py(px(8.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(palette.fg)
                            .child("最近的文件"),
                    )
                    .child(
                        Button::new("prefs-clear-recent")
                            .label("清除全部")
                            .small()
                            .disabled(recent_empty)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.on_clear_recent_files(window, cx);
                            })),
                    ),
            )
            .when(recent_empty, |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.fg_muted)
                        .py(px(4.))
                        .child("没有最近打开的文件"),
                )
            })
            .when(!recent_empty, |el| el.children(recent_rows));

        div()
            .flex()
            .flex_col()
            .child(prefs_row(
                palette,
                "主题",
                Some("切换使用圆形扩散转场，浮层跟随亮暗配色；在「主题」页可以选择自定义主题。"),
                theme_control.into_any_element(),
            ))
            .child(prefs_row(
                palette,
                "编辑器缩放",
                Some("与显示菜单 ⇧⌘= / ⇧⌘- 同一步长（×1.1）。"),
                zoom_control.into_any_element(),
            ))
            .child(prefs_divider(palette))
            .child(prefs_row(
                palette,
                "启动时恢复上次打开的标签页",
                None,
                restore_switch.into_any_element(),
            ))
            .child(prefs_row(
                palette,
                "启动时显示侧边栏",
                Some("只影响下次启动，不改变当前窗口；恢复会话时跟随上次退出的状态。"),
                sidebar_switch.into_any_element(),
            ))
            .child(prefs_divider(palette))
            .child(prefs_row(
                palette,
                "停止输入后自动保存",
                Some("仅对已保存过的文件生效；停止输入所选秒数后自动写入磁盘。未命名文档不会弹出另存为对话框。"),
                auto_save_delay_control.into_any_element(),
            ))
            .child(prefs_row(
                palette,
                "切换到其它应用时自动保存",
                Some("仅对已保存过的文件生效；窗口失焦或应用切走时保存未保存的修改。"),
                auto_save_blur_switch.into_any_element(),
            ))
            .child(prefs_divider(palette))
            .child(recent_section)
            .into_any_element()
    }

    // ---- 主题页：浅 / 深两栏候选列表（内置 + themes 目录下的自定义主题） ----

    fn render_prefs_themes(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let light_column = self.render_prefs_theme_column(false, palette, cx);
        let dark_column = self.render_prefs_theme_column(true, palette, cx);
        let themes_dir = theme::themes_dir(cx);
        let reload_button = Button::new("prefs-themes-reload")
            .label("重新加载")
            .small()
            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                this.prefs_reload_themes(cx);
            }));
        let reveal_button = Button::new("prefs-themes-reveal")
            .label(crate::menus::reveal_target_label())
            .small()
            .disabled(themes_dir.is_none())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if let Some(dir) = theme::themes_dir(cx) {
                    this.reveal_in_finder(&dir, window, cx);
                }
            }));
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    .child(light_column)
                    .child(dark_column),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .pt(px(12.))
                    .child(prefs_divider(palette))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(palette.fg_secondary)
                                    .child("把 .json 文件放进 themes 文件夹即可；格式说明见仓库 docs/THEMES.md。"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .child(reveal_button)
                                    .child(reload_button),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.fg_muted)
                            .child("浅色与深色各自选择；选中后立即生效并保存，改动主题文件后点「重新加载」。"),
                    ),
            )
            .into_any_element()
    }

    /// 主题页的一栏：标题 + 候选列表（「内置」+ 外观匹配的自定义主题）。
    fn render_prefs_theme_column(
        &self,
        dark: bool,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_id = {
            let state = cx.global::<ThemeState>();
            if dark {
                state.selected_dark.clone()
            } else {
                state.selected_light.clone()
            }
        };
        let registry: Vec<std::sync::Arc<theme::custom::ThemeFile>> =
            cx.global::<ThemeState>().registry.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        let builtin_selected = selected_id == theme::custom::BUILTIN_ID;
        let builtin_id: &'static str = Box::leak(
            format!("prefs-theme-builtin-{}", if dark { "dark" } else { "light" }).into_boxed_str(),
        );
        rows.push(
            self.render_prefs_theme_row(
                builtin_id,
                theme::custom::BUILTIN_ID,
                0,
                "内置",
                builtin_selected,
                &[],
                dark,
                palette,
                cx,
            )
            .into_any_element(),
        );
        let mut index_offset = 1usize;
        for entry in registry.iter() {
            if !entry.supports(dark) {
                continue;
            }
            let index = index_offset;
            index_offset += 1;
            let theme_id: &'static str = Box::leak(entry.id.clone().into_boxed_str());
            rows.push(
                self.render_prefs_theme_row(
                    Box::leak(format!("prefs-theme-{index}-{}", entry.id).into_boxed_str()),
                    theme_id,
                    index,
                    &entry.name,
                    selected_id == entry.id,
                    &entry.warnings,
                    dark,
                    palette,
                    cx,
                )
                .into_any_element(),
            );
        }
        let title = if dark { "深色" } else { "浅色" };
        div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(palette.fg)
                    .child(format!("{title}主题")),
            )
            .children(rows)
            .into_any_element()
    }

    /// 主题候选行：名字 + 选中高亮 + 警告提示（黄色小字）。
    #[allow(clippy::too_many_arguments)]
    fn render_prefs_theme_row(
        &self,
        id: &'static str,
        theme_id: &'static str,
        index: usize,
        name: &str,
        selected: bool,
        warnings: &[String],
        dark: bool,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = name.to_string();
        let warnings: Vec<String> = warnings.to_vec();
        let warning_color = palette.syntax.variable;
        let mut row = div()
            .id((id, index))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(if selected {
                palette.accent
            } else {
                palette.border
            })
            .bg(if selected {
                palette.selected_bg
            } else {
                palette.elevated
            })
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover_bg))
            .aria_label(format!("主题{}（{}）", name, if dark { "深色" } else { "浅色" }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.prefs_select_theme(dark, theme_id, cx);
            }))
            .test_support();
        row = row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(if selected { palette.fg } else { palette.fg_secondary })
                        .child(name.clone()),
                )
                .when(selected, |el| {
                    el.child(
                        svg()
                            .path(IconName::Check.path())
                            .size(px(13.))
                            .text_color(palette.accent),
                    )
                }),
        );
        if !warnings.is_empty() {
            row = row.child(
                div()
                    .text_size(px(10.5))
                    .text_color(warning_color)
                    .child(warnings.join("；")),
            );
        }
        row.into_any_element()
    }

    /// 选中某模式的自定义主题：立即生效、写设置；当前模式受影响时刷新浮层。
    fn prefs_select_theme(&mut self, dark: bool, id: &'static str, cx: &mut Context<Self>) {
        let changed = theme::select_theme(cx, dark, id);
        if changed && cx.global::<ThemeState>().mode.is_dark() == dark {
            cx.notify();
        }
        self.persist_settings_snapshot(cx);
    }

    /// 重新扫描主题目录：文件改动 / 新增在此时生效。
    fn prefs_reload_themes(&mut self, cx: &mut Context<Self>) {
        theme::reload_registry(cx);
        cx.notify();
    }

    fn render_prefs_images(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(prefs) = self.prefs.as_ref() else {
            return div().into_any_element();
        };
        let value = prefs.image_input.read(cx).value().to_string();
        let preview = images::preview_for_doc(&value);
        let input_el = Input::new(&prefs.image_input)
            .id("prefs-image-input")
            .small()
            .h(px(34.))
            .w(px(280.))
            .px(px(10.))
            .text_size(px(13.))
            .aria_label("图片保存目录")
            .into_any_element();
        div()
            .flex()
            .flex_col()
            .child(prefs_row(
                palette,
                "粘贴与插入图片的保存位置",
                Some("支持 ${filename}（文档主文件名）与 ${date}；留空使用 assets。路径相对文档所在目录。"),
                input_el,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(4.))
                    .py(px(2.))
                    .text_size(px(11.5))
                    .text_color(palette.fg_secondary)
                    .child("示例：笔记.md →")
                    .child(
                        div()
                            .font_family(crate::shell::mono_family())
                            .text_size(px(11.))
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.panel)
                            .text_color(palette.fg)
                            .child(preview),
                    ),
            )
            .when_some(prefs.image_error.clone(), |el, err| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .py(px(2.))
                        .text_size(px(11.5))
                        .text_color(gpui_kit::component::Theme::global(cx).colors.danger)
                        .child(err),
                )
            })
            .child(prefs_divider(palette))
            .child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(palette.fg_muted)
                    .child(
                        "设置立即生效：粘贴图片或「插入图片…」都会保存到这里，Markdown 里写相对路径。",
                    ),
            )
            .into_any_element()
    }

    /// 「导出」页：上半是 pandoc 状态（版本 + 路径 / 未安装提示 + 重新检测），
    /// 下半是自定义导出命令列表与添加表单。改动立即写入 settings.json。
    fn render_prefs_export(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(prefs) = self.prefs.as_ref() else {
            return div().into_any_element();
        };

        // pandoc 状态。
        let (pandoc_info, pandoc_checked) = {
            let global = cx.global::<AppState>();
            (global.pandoc_info.clone(), global.pandoc_checked)
        };
        let status_text = match (&pandoc_info, pandoc_checked) {
            (Some(info), _) => format!("pandoc {}（{}）", info.version, info.path.display()),
            (None, true) => "未安装 pandoc — 运行 brew install pandoc".to_string(),
            (None, false) => "正在检测 pandoc…".to_string(),
        };
        let pandoc_section = div()
            .flex()
            .flex_col()
            .child(prefs_row(
                palette,
                "pandoc",
                Some("Word / OpenOffice / EPUB / RTF / LaTeX 导出与全部导入都依赖 pandoc。"),
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .min_w(px(0.))
                    .flex_1()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("prefs-pandoc-status")
                            .min_w(px(0.))
                            .flex_shrink(1.0)
                            .truncate()
                            .font_family(crate::shell::mono_family())
                            .text_size(px(11.))
                            .text_color(if pandoc_info.is_some() {
                                palette.fg_secondary
                            } else {
                                gpui_kit::component::Theme::global(cx).colors.danger
                            })
                            .child(status_text),
                    )
                    .child(
                        Button::new("prefs-pandoc-redetect")
                            .label("重新检测")
                            .small()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.redetect_pandoc(window, cx);
                            })),
                    )
                    .into_any_element(),
            ))
            .child(prefs_divider(palette));

        // 自定义导出命令列表。
        let rows: Vec<AnyElement> = cx
            .global::<AppState>()
            .settings
            .custom_exports
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let name = entry.name.clone();
                div()
                    .id(("prefs-custom-row", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(RADIUS))
                    .hover(|style| style.bg(palette.hover_bg))
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(150.))
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(palette.fg)
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(crate::shell::mono_family())
                            .text_size(px(11.))
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.panel)
                            .text_color(palette.fg_secondary)
                            .child(if entry.ext.is_empty() {
                                "—".to_string()
                            } else {
                                format!(".{}", entry.ext)
                            }),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .truncate()
                            .font_family(crate::shell::mono_family())
                            .text_size(px(11.))
                            .text_color(palette.fg_muted)
                            .child(entry.command.clone()),
                    )
                    .child(
                        div()
                            .id(("prefs-custom-remove", index))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .cursor_pointer()
                            .aria_label(format!("删除自定义导出{name}"))
                            .hover(|style| style.bg(palette.selected_bg))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.prefs_remove_custom_export(index, window, cx);
                            }))
                            .child(
                                svg()
                                    .path(IconName::X.path())
                                    .size(px(11.))
                                    .text_color(palette.fg_muted),
                            )
                            .test_support(),
                    )
                    .into_any_element()
            })
            .collect();
        let custom_empty = cx.global::<AppState>().settings.custom_exports.is_empty();
        let custom_section = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(palette.fg)
                    .py(px(8.))
                    .child("自定义导出命令"),
            )
            .when(custom_empty, |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.fg_muted)
                        .py(px(4.))
                        .child("没有自定义导出命令。添加后会列在「文件 › 导出」子菜单底部。"),
                )
            })
            .when(!custom_empty, |el| el.children(rows));

        // 添加表单：名称 / 扩展名 / 命令 + 添加按钮（名称或命令为空时禁用）。
        let name_value = prefs.custom_name_input.read(cx).value().trim().to_string();
        let command_value = prefs
            .custom_command_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let can_add = !name_value.is_empty() && !command_value.is_empty();
        let input_el = |state: &Entity<InputState>, id: &'static str, width: f32, label: &'static str| {
            Input::new(state)
                .id(id)
                .small()
                .h(px(34.))
                .w(px(width))
                .px(px(10.))
                .text_size(px(12.5))
                .aria_label(label)
                .into_any_element()
        };
        let add_form = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .mt(px(6.))
            .child(prefs_divider(palette))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(input_el(
                        &prefs.custom_name_input,
                        "prefs-custom-name",
                        150.,
                        "自定义导出名称",
                    ))
                    .child(input_el(
                        &prefs.custom_ext_input,
                        "prefs-custom-ext",
                        90.,
                        "自定义导出扩展名",
                    ))
                    .child(input_el(
                        &prefs.custom_command_input,
                        "prefs-custom-command",
                        230.,
                        "自定义导出命令",
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(palette.fg_muted)
                            .child(
                                "命令通过 /bin/sh -c 执行，Markdown 源码写入标准输入；支持 ${outputPath}、${filename}、${docDir} 占位符。",
                            ),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            Button::new("prefs-custom-add")
                                .label("添加")
                                .small()
                                .disabled(!can_add)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.prefs_add_custom_export(window, cx);
                                })),
                        ),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .child(pandoc_section)
            .child(custom_section)
            .child(add_form)
            .into_any_element()
    }

    fn render_prefs_shortcuts(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let groups = prefs::shortcut_groups(cx.platform_info().is_mac());
        div()
            .flex()
            .flex_col()
            .children(groups.into_iter().map(|group| {
                div()
                    .flex()
                    .flex_col()
                    .pb(px(10.))
                    .mb(px(6.))
                    .border_b(px(DIVIDER))
                    .border_color(palette.border)
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.fg_secondary)
                            .py(px(4.))
                            .child(group.title),
                    )
                    .children(group.rows.into_iter().map(|row| {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .py(px(4.))
                            .px(px(4.))
                            .rounded(px(RADIUS))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.fg)
                                    .child(row.label),
                            )
                            .child(
                                div()
                                    .font_family(crate::shell::mono_family())
                                    .text_size(px(11.))
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(RADIUS_SM))
                                    .bg(palette.panel)
                                    .border_1()
                                    .border_color(palette.border)
                                    .text_color(palette.fg_secondary)
                                    .child(row.keys),
                            )
                    }))
            }))
            .into_any_element()
    }

    fn render_prefs_about(
        &self,
        palette: &'static theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let version = env!("CARGO_PKG_VERSION");
        let data_dir = crate::settings::data_dir();
        let settings_path = data_dir
            .as_ref()
            .map(|dir| dir.join(crate::settings::SETTINGS_FILE_NAME));
        let snapshots_dir = data_dir.as_ref().map(|dir| session::snapshots_dir(dir));

        let path_chip = |path: Option<&PathBuf>, id: &'static str| -> AnyElement {
            div()
                .id(id)
                .min_w(px(0.))
                .flex_shrink(1.0)
                .truncate()
                .font_family(crate::shell::mono_family())
                .text_size(px(11.))
                .text_color(palette.fg_secondary)
                .child(
                    path.map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "（未知）".to_string()),
                )
                .into_any_element()
        };
        let reveal_button = |id: &'static str, path: Option<PathBuf>| -> AnyElement {
            div()
                .flex_shrink_0()
                .when_some(path, |el, path| {
                    el.child(
                        Button::new(id)
                            .label(crate::menus::reveal_target_label())
                            .small()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.reveal_in_finder(&path, window, cx);
                            })),
                    )
                })
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.fg)
                    .child(format!("PdEditor {version}")),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(palette.fg_secondary)
                    .child("一个克制、快速的 Markdown 所见即所得编辑器。基于 Rust 与 gpui-kit（GPUI 0.3）构建。"),
            )
            .child(prefs_divider(palette))
            .child(prefs_row(
                palette,
                "设置文件",
                Some("主题、侧边栏、缩放、最近文件等都在这里保存。"),
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_w(px(0.))
                    .flex_1()
                    .gap(px(10.))
                    .child(path_chip(settings_path.as_ref(), "prefs-settings-path"))
                    .child(reveal_button(
                        "prefs-reveal-settings",
                        settings_path.clone(),
                    ))
                    .into_any_element(),
            ))
            .child(prefs_row(
                palette,
                "崩溃快照目录",
                Some("未保存内容每 20 秒写入这里，异常退出后可恢复。"),
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_w(px(0.))
                    .flex_1()
                    .gap(px(10.))
                    .child(path_chip(snapshots_dir.as_ref(), "prefs-snapshots-path"))
                    .child(reveal_button("prefs-reveal-snapshots", snapshots_dir.clone()))
                    .into_any_element(),
            ))
            .into_any_element()
    }
}

/// 一行设置：左侧标签（+ 可选帮助文字），右侧控件。
fn prefs_row(
    palette: &'static theme::Palette,
    label: &str,
    help: Option<&str>,
    control: AnyElement,
) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(16.))
        .py(px(8.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .max_w(px(280.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(palette.fg)
                        .child(label.to_string()),
                )
                .children(help.map(|text| {
                    div()
                        .text_size(px(11.))
                        .line_height(px(15.))
                        .text_color(palette.fg_muted)
                        .child(text.to_string())
                })),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .min_w(px(0.))
                .flex_1()
                .gap(px(8.))
                .child(control),
        )
        .into_any_element()
}

/// 设置分页里的水平分割线。
fn prefs_divider(palette: &'static theme::Palette) -> AnyElement {
    div()
        .h(px(DIVIDER))
        .w_full()
        .bg(palette.border)
        .my(px(6.))
        .into_any_element()
}

/// 缩放步进器的小按钮（− / +）。
fn prefs_step_button(
    id: &'static str,
    glyph: &'static str,
    enabled: bool,
    palette: &'static theme::Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label = if glyph == "+" { "放大" } else { "缩小" };
    div()
        .id(id)
        .aria_label(label)
        .size(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(palette.border)
        .text_size(px(13.))
        .text_color(if enabled {
            palette.fg_secondary
        } else {
            palette.fg_faint
        })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|style| style.bg(palette.hover_bg).text_color(palette.fg))
                .on_click(on_click)
        })
        .child(glyph.to_string())
        .test_support()
        .into_any_element()
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 行内命名框失焦确认：InputState 的 Focus/Blur 事件不经过轨道节点，
        // 在每帧开始时比较实际焦点状态，失焦后延后到帧外确认。
        let blurred_edit = if let Some(edit) = self.workspace.explorer.editing.as_ref() {
            let focused = edit.input.read(cx).focus_handle(cx).is_focused(window);
            if focused {
                self.explorer_edit_focused = true;
                None
            } else if self.explorer_edit_focused {
                self.explorer_edit_focused = false;
                Some(edit.id)
            } else {
                None
            }
        } else {
            self.explorer_edit_focused = false;
            None
        };
        if let Some(edit_id) = blurred_edit {
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    let same = this
                        .workspace
                        .explorer
                        .editing
                        .as_ref()
                        .is_some_and(|edit| edit.id == edit_id);
                    if same {
                        this.confirm_explorer_edit(window, cx);
                    }
                });
            });
        }

        self.pump_find_timers(window, cx);
        let palette = theme::palette(cx);
        let mode = cx.global::<ThemeState>().mode;
        let now = Instant::now();

        // 原生菜单只在菜单相关状态变化时重建（最近文件、文档列表、勾选态、焦点/全屏）。
        // 菜单栏跟随焦点窗口：refresh_menus 里只在窗口处于焦点态时才 set_menus。
        let menu_state = self.menu_state(window, cx);
        let menu_flags = menu_state.clone();
        if self.last_menu_state.as_ref() != Some(&menu_state) {
            self.last_menu_state = Some(menu_state);
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |this, cx| this.refresh_menus(window, cx));
            });
        }

        // 原生窗口标题与文档同步（新建的未命名文档、保存后、修改后的「已编辑」）；
        // Mission Control 与「窗口」菜单读取的是同一份标题。
        let active_title = self
            .workspace
            .active_doc()
            .map(|doc| (doc.title(), doc.dirty));
        let native_title = menus::window_native_title(
            active_title
                .as_ref()
                .map(|(title, dirty)| (title.as_str(), *dirty)),
        );
        if self.last_window_title.as_deref() != Some(native_title.as_str()) {
            self.last_window_title = Some(native_title.clone());
            window.set_window_title(&native_title);
        }

        // 同一帧的透明度与几何必须用同一个 eased 值，所以在 render 阶段算一次。
        let active: Option<(ThemeTransition, f32)> =
            match cx.global::<ThemeState>().transition.clone() {
                Some(transition) => {
                    if transition.viewport != window.viewport_size() {
                        // 窗口尺寸变化时快照几何已不匹配，直接结束动画。
                        cx.global_mut::<ThemeState>().transition = None;
                        log::info!("theme transition aborted: viewport size changed");
                        None
                    } else if transition.raw_progress(now) >= 1.0 {
                        cx.global_mut::<ThemeState>().transition = None;
                        log::info!("theme transition finished");
                        None
                    } else {
                        let eased = transition.eased(now);
                        Some((transition, eased))
                    }
                }
                None => None,
            };

        let gap_ms = match (&active, self.last_frame_at.get()) {
            (Some(_), Some(previous)) => {
                Some(now.saturating_duration_since(previous).as_secs_f32() * 1000.0)
            }
            (Some(_), None) => None,
            (None, _) => {
                self.last_frame_at.set(None);
                None
            }
        };
        if active.is_some() {
            self.last_frame_at.set(Some(now));
        }

        let live_opacity = match &active {
            Some((transition, eased)) if !transition.to_dark => {
                transition::shrink_live_opacity(*eased)
            }
            _ => 1.0,
        };

        let on_toggle_theme = cx.listener(|this, _: &ClickEvent, window, cx| {
            let origin = this.theme_toggle_origin(window);
            log::debug!(
                "toggle theme via button click, origin=({:.1},{:.1})",
                origin.x.as_f32(),
                origin.y.as_f32()
            );
            theme::toggle_theme(window, cx, origin);
            this.persist_settings(window, cx);
            cx.notify();
        });

        // 标题栏、状态栏数据
        let doc_title = self
            .workspace
            .active_doc()
            .map(|doc| (doc.title(), doc.dirty));
        let root_name = self
            .workspace
            .root
            .as_ref()
            .and_then(|root| root.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let active_status = self.workspace.active_doc().map(|doc| {
            let cursor = doc.editor.cursor_position(cx);
            (
                doc.id,
                cursor,
                if doc.kind == DocKind::Markdown {
                    Some(doc.editor.word_count(cx))
                } else {
                    None
                },
                doc.editor.language_name(),
                doc.editor.view_mode(),
            )
        });
        if let Some((id, cursor, ..)) = &active_status {
            self.cursor_cache = Some((*id, cursor.0, cursor.1));
        }
        let status_info = StatusInfo {
            root_name: root_name.as_deref(),
            active: active_status
                .as_ref()
                .map(|(_, cursor, word_count, language, view_mode)| ActiveDocInfo {
                    word_count: *word_count,
                    cursor: *cursor,
                    language,
                    view_mode: *view_mode,
                    pending_style: self
                        .workspace
                        .active_doc()
                        .and_then(|doc| doc.editor.pending_style_label(cx)),
                }),
        };

        let sidebar_visible = self.workspace.sidebar_visible;
        // 大纲面板数据（侧边栏可见且当前面板为大纲时才需要）；当前项变化时滚动到可见。
        let outline = self.outline_data(cx);
        if self.outline_count != outline.items.len() {
            self.outline_count = outline.items.len();
            self.outline_scroll
                .reset_with_uniform_height(self.outline_count, px(crate::shell::TREE_ROW_HEIGHT));
        }
        let outline_current_index = outline
            .current
            .and_then(|current| outline.items.iter().position(|item| item.block_id == current));
        if self.outline_current_index != outline_current_index {
            self.outline_current_index = outline_current_index;
            if let Some(index) = outline_current_index {
                self.outline_scroll.scroll_to_reveal_item(index);
            }
        }
        // 非 mac：标题栏内的 AppMenuBar 实体（首次渲染时创建）与 Linux 关闭按钮
        // 的回调（与系统关窗请求同一流程）。
        #[cfg(not(target_os = "macos"))]
        let (title_menu_bar, title_on_close) = {
            let menu_bar = self
                .menu_bar
                .get_or_insert_with(|| AppMenuBar::new(cx))
                .clone();
            let weak = cx.entity().downgrade();
            let on_close = Box::new(
                move |_event: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |this, cx| this.handle_close_button(window, cx));
                },
            ) as title_bar::CloseWindowCallback;
            (Some(menu_bar), on_close)
        };
        #[cfg(target_os = "macos")]
        let (title_menu_bar, title_on_close) = (
            None,
            Box::new(|_: &ClickEvent, _: &mut Window, _: &mut App| {})
                as title_bar::CloseWindowCallback,
        );
        let title_el = title_bar::render(
            palette,
            doc_title
                .as_ref()
                .map(|(name, dirty)| (name.as_str(), *dirty)),
            title_menu_bar,
            title_on_close,
        )
        .into_any_element();
        let activity_el = activity_bar::render(
            palette,
            mode,
            sidebar_visible,
            self.workspace.sidebar_panel == SidePanel::Files,
            self.workspace.sidebar_panel == SidePanel::Outline,
            self.workspace.sidebar_panel == SidePanel::Search,
            self.theme_button_bounds.clone(),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.set_sidebar_panel(SidePanel::Files, window, cx);
            }),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.set_sidebar_panel(SidePanel::Outline, window, cx);
            }),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.set_sidebar_panel(SidePanel::Search, window, cx);
            }),
            // 与 ⌘, / 菜单「偏好设置…」同一入口：toggle_prefs 自带打开/关闭切换。
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_prefs(window, cx);
            }),
            on_toggle_theme,
        )
        .into_any_element();
        let sidebar_el: Option<AnyElement> = sidebar_visible
            .then(|| match self.workspace.sidebar_panel {
                SidePanel::Files => {
                    side_bar::render(&self.workspace, &self.explorer_focus, cx).into_any_element()
                }
                SidePanel::Outline => {
                    let weak = cx.entity().downgrade();
                    let on_reveal = move |block_id: u64, window: &mut Window, cx: &mut App| {
                        let _ = weak.update(cx, |this, cx| {
                            this.reveal_outline_item(block_id, window, cx);
                        });
                    };
                    side_bar::render_outline(
                        &outline,
                        &self.outline_scroll,
                        self.workspace.sidebar_width,
                        on_reveal,
                        cx,
                    )
                    .into_any_element()
                }
                SidePanel::Search => {
                    // 重启后面板恢复为搜索但状态还没建：延后创建（避免渲染中建订阅）。
                    if self.search.is_none() {
                        let weak = cx.entity().downgrade();
                        window.defer(cx, move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.open_search_panel(window, cx);
                            });
                        });
                        div().into_any_element()
                    } else {
                        side_bar::render_search(self, cx).into_any_element()
                    }
                }
            })
            .map(|el| el.into_any_element());
        let editor_el = editor_area::render(self, window, cx).into_any_element();
        let resize_handle_el: Option<AnyElement> = sidebar_visible.then(|| {
            let handle_left = ACTIVITY_BAR_WIDTH
                + DIVIDER
                + self.workspace.sidebar_width
                + DIVIDER / 2.0
                - SIDEBAR_RESIZE_HIT_WIDTH / 2.0;
            div()
                .id("sidebar-resize-handle")
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(handle_left))
                .w(px(SIDEBAR_RESIZE_HIT_WIDTH))
                .cursor_col_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(Self::on_resize_handle_mouse_down),
                )
                .into_any_element()
        });
        let status_el = status_bar::render(
            palette,
            &status_info,
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_source_mode(window, cx);
            }),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_word_count_panel(window, cx);
            }),
        )
        .into_any_element();

        let key_context = if cfg!(debug_assertions) && std::env::var_os("PD_EDITOR_TEST_HOOKS").is_some() {
            "Workspace TestHooks"
        } else {
            "Workspace"
        };
        let mut root = div()
            .id("workbench")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.surface)
            .text_color(palette.fg)
            .text_size(px(UI_FONT_SIZE))
            .font_family(ui_family())
            .key_context(key_context)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| {
                this.new_untitled(window, cx);
            }))
            // 新建 / 关闭窗口不依赖文档状态，始终挂载。
            .on_action(cx.listener(|this, _: &NewWindow, window, cx| {
                this.new_window(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                this.request_close_window(window, cx);
            }))
            .on_action(cx.listener(|this, action: &FocusWindowAction, _window, cx| {
                this.focus_window(action, _window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusNextWindow, _window, cx| {
                this.focus_next_window(_window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
                this.prompt_open_files(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
                this.prompt_open_folder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                this.request_quit(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.toggle_sidebar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseFolder, window, cx| {
                this.close_folder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowAbout, window, cx| {
                this.show_about(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.toggle_prefs(window, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickOpen, window, cx| {
                this.open_quick_open(window, cx);
            }))
            // 命令面板：任何焦点位置都能打开（未保存对话框打开时不抢焦点，见
            // open_command_palette 开头的检查）。
            .on_action(cx.listener(|this, _: &CommandPalette, window, cx| {
                this.open_command_palette(window, cx);
            }))
            // 自动保存「失焦保存」测试钩子（⌃⌥⇧Q，仅 TEST_HOOKS 下有绑定）：
            // 与窗口失焦调用同一个处理函数。
            .on_action(cx.listener(|this, _: &TriggerBlurAutoSave, window, cx| {
                this.auto_save_on_window_deactivated(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SearchInFiles, window, cx| {
                this.open_search_panel(window, cx);
            }))
            .on_action(cx.listener(|this, action: &OpenRecentFileAction, window, cx| {
                this.on_open_recent_file(action, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowFileTree, window, cx| {
                this.show_file_tree(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFullscreen, window, cx| {
                this.toggle_fullscreen(window, cx);
            }))
            .on_action(cx.listener(|_this, _: &MinimizeWindow, window, _cx| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_this, _: &ZoomWindow, window, _cx| {
                window.zoom_window();
            }))
            .on_action(cx.listener(|this, action: &ActivateDocumentAction, window, cx| {
                this.activate_doc(action.id, window, cx);
            }))
            .on_action(cx.listener(|_this, _: &MarkdownReference, _window, cx| {
                cx.open_url("https://commonmark.org/help/");
            }))
            // 导入不依赖活动文档（结果作为新未命名文档打开），始终挂载。
            .on_action(cx.listener(
                |this, action: &ImportPandocAction, window, cx| {
                    this.import_from_pandoc(action.kind, window, cx);
                },
            ))
            .on_action(cx.listener(|this, _: &ImportFromTestPath, window, cx| {
                this.import_from_test_path(window, cx);
            }))
            // 以下动作只在菜单项可用时挂载监听：AppKit 的 validateMenuItem 通过
            // is_action_available 判断可用性，未挂载监听才能让 .disabled(true) 真正置灰。
            .when(menu_flags.has_visible_recent(), |this| {
                this.on_action(cx.listener(|this, _: &ClearRecentFiles, window, cx| {
                    this.on_clear_recent_files(window, cx);
                }))
            })
            .when(menu_flags.has_active_path(), |this| {
                this.on_action(cx.listener(|this, _: &RevealActiveInFinder, window, cx| {
                    this.reveal_active_in_finder(window, cx);
                }))
                .on_action(cx.listener(|this, _: &RenameActive, window, cx| {
                    this.rename_active_from_menu(window, cx);
                }))
                .on_action(cx.listener(|this, _: &MoveActive, window, cx| {
                    this.prompt_move_active(window, cx);
                }))
                .on_action(cx.listener(|this, _: &DeleteActive, window, cx| {
                    this.delete_active_from_menu(window, cx);
                }))
            })
            .when(menu_flags.has_active_doc, |this| {
                this.on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                    this.request_close_active(window, cx);
                }))
                .on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                    this.save_active(window, cx);
                }))
                .on_action(cx.listener(|this, _: &SaveAs, window, cx| {
                    this.save_active_as(window, cx);
                }))
                .on_action(cx.listener(|this, _: &ExportHtml, window, cx| {
                    this.export_active_html(window, cx);
                }))
                .on_action(cx.listener(|this, _: &ExportPdf, window, cx| {
                    this.export_active_pdf(window, cx);
                }))
                .on_action(cx.listener(|this, _: &ExportImage, window, cx| {
                    this.export_active_image(window, cx);
                }))
                .on_action(cx.listener(
                    |this, action: &ExportPandocAction, window, cx| {
                        this.export_active_pandoc(action.format, window, cx);
                    },
                ))
                .on_action(cx.listener(|this, _: &Print, window, cx| {
                    this.print_active(window, cx);
                }))
                .on_action(cx.listener(|this, _: &SelectParagraph, window, cx| {
                    this.select_paragraph_in_active(window, cx);
                }))
                .on_action(cx.listener(|this, _: &SelectLine, window, cx| {
                    this.select_line_in_active(window, cx);
                }))
                .on_action(cx.listener(|_this, _: &InputUndo, _window, _cx| {}))
                .on_action(cx.listener(|_this, _: &InputRedo, _window, _cx| {}))
                .on_action(cx.listener(|_this, _: &InputCut, _window, _cx| {}))
                .on_action(cx.listener(|_this, _: &InputCopy, _window, _cx| {}))
                .on_action(cx.listener(|_this, _: &InputPaste, _window, _cx| {}))
                .on_action(cx.listener(|_this, _: &InputSelectAll, _window, _cx| {}))
            })
            .when(menu_flags.has_docs(), |this| {
                this.on_action(cx.listener(|this, _: &CloseAllTabs, window, cx| {
                    this.close_all_tabs(window, cx);
                }))
                .on_action(cx.listener(|this, _: &SaveAll, window, cx| {
                    this.save_all_docs(window, cx);
                }))
            })
            // 自定义导出命令：有配置才挂载（无配置时测试钩子按键也无副作用）。
            .when(
                menu_flags.has_active_doc && !menu_flags.custom_exports.is_empty(),
                |this| {
                    this.on_action(cx.listener(
                        |this, action: &CustomExportAction, window, cx| {
                            this.run_custom_export(action.index, window, cx);
                        },
                    ))
                },
            )
            .when(menu_flags.can_copy_as(), |this| {
                this.on_action(cx.listener(|this, _: &CopyAsPlainText, window, cx| {
                    this.copy_active_as(CopyKind::PlainText, window, cx);
                }))
                .on_action(cx.listener(|this, _: &CopyAsMarkdown, window, cx| {
                    this.copy_active_as(CopyKind::Markdown, window, cx);
                }))
                .on_action(cx.listener(|this, _: &CopyAsHtml, window, cx| {
                    this.copy_active_as(CopyKind::Html, window, cx);
                }))
            })
            .when(menu_flags.can_toggle_source_mode(), |this| {
                this.on_action(cx.listener(Self::on_toggle_source_mode))
            })
            .when(menu_flags.can_insert_table, |this| {
                this.on_action(cx.listener(|this, _: &InsertTable, window, cx| {
                    this.insert_table_in_active(window, cx);
                }))
            })
            .when(menu_flags.can_heading_ops, |this| {
                this.on_action(cx.listener(|this, action: &SetHeadingAction, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Heading(action.level), window, cx);
                }))
                .on_action(cx.listener(|this, _: &PromoteHeading, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Promote, window, cx);
                }))
                .on_action(cx.listener(|this, _: &DemoteHeading, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Demote, window, cx);
                }))
            })
            .when(menu_flags.can_quote_ops, |this| {
                this.on_action(cx.listener(|this, _: &ToggleQuote, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Quote, window, cx);
                }))
            })
            .when(menu_flags.can_list_ops, |this| {
                this.on_action(cx.listener(|this, _: &ToggleBulletList, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Bullet, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleOrderedList, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Ordered, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleTaskList, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Task, window, cx);
                }))
            })
            .when(menu_flags.can_code_ops, |this| {
                this.on_action(cx.listener(|this, _: &ToggleCodeBlock, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::CodeBlock, window, cx);
                }))
            })
            .when(menu_flags.can_math_ops, |this| {
                this.on_action(cx.listener(|this, _: &ToggleMathBlock, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::MathBlock, window, cx);
                }))
            })
            .when(menu_flags.can_task_state, |this| {
                this.on_action(cx.listener(|this, _: &TaskToggle, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::TaskState(None), window, cx);
                }))
                .on_action(cx.listener(|this, _: &TaskDone, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::TaskState(Some(true)), window, cx);
                }))
                .on_action(cx.listener(|this, _: &TaskUndone, window, cx| {
                    this.run_paragraph_in_active(
                        ParagraphCommand::TaskState(Some(false)),
                        window,
                        cx,
                    );
                }))
            })
            .when(menu_flags.can_indent, |this| {
                this.on_action(cx.listener(|this, _: &IndentMore, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Indent(false), window, cx);
                }))
                .on_action(cx.listener(|this, _: &OutdentList, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Indent(true), window, cx);
                }))
            })
            .when(menu_flags.has_active_block, |this| {
                this.on_action(cx.listener(|this, _: &InsertParagraphAbove, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::ParagraphAbove, window, cx);
                }))
                .on_action(cx.listener(|this, _: &InsertParagraphBelow, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::ParagraphBelow, window, cx);
                }))
                .on_action(cx.listener(|this, _: &InsertRule, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::Rule, window, cx);
                }))
                .on_action(cx.listener(|this, _: &InsertFrontMatter, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::FrontMatter, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ResizeTable, window, cx| {
                    this.run_paragraph_in_active(ParagraphCommand::ResizeTable, window, cx);
                }))
            })
            .when(menu_flags.has_active_doc, |this| {
                this.on_action(cx.listener(|this, _: &ShowOutline, window, cx| {
                    this.show_outline(window, cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleWordCount, window, cx| {
                    this.toggle_word_count_panel(window, cx);
                }))
                .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                    this.zoom_editor(1, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                    this.zoom_editor(-1, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ZoomReset, window, cx| {
                    this.zoom_editor(0, window, cx);
                }))
            })
            .when(menu_flags.can_focus_modes(), |this| {
                this.on_action(cx.listener(|this, _: &ToggleFocusMode, window, cx| {
                    let on = !this.focus_mode;
                    this.set_focus_mode(on, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleTypewriterMode, window, cx| {
                    let on = !this.typewriter_mode;
                    this.set_typewriter_mode(on, window, cx);
                }))
            })
            .when(menu_flags.can_format, |this| {
                this.on_action(cx.listener(|this, _: &Bold, window, cx| {
                    this.apply_format_in_active(FormatCommand::Bold, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Italic, window, cx| {
                    this.apply_format_in_active(FormatCommand::Italic, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Strikethrough, window, cx| {
                    this.apply_format_in_active(FormatCommand::Strike, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Code, window, cx| {
                    this.apply_format_in_active(FormatCommand::Code, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Highlight, window, cx| {
                    this.apply_format_in_active(FormatCommand::Highlight, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Link, window, cx| {
                    this.apply_format_in_active(FormatCommand::Link, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ClearStyles, window, cx| {
                    this.apply_format_in_active(FormatCommand::ClearStyles, window, cx);
                }))
                .on_action(cx.listener(|this, _: &InsertImage, window, cx| {
                    this.prompt_insert_image(window, cx);
                }))
                .on_action(cx.listener(|this, _: &PasteImage, window, cx| {
                    this.paste_image_from_clipboard(window, cx);
                }))
            })
            .when(menu_flags.has_active_doc, |this| {
                this.on_action(cx.listener(|this, _: &Find, window, cx| {
                    this.open_find_bar(false, window, cx);
                }))
                .on_action(cx.listener(|this, _: &Replace, window, cx| {
                    this.open_find_bar(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &FindNext, window, cx| {
                    this.find_step(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &FindPrev, window, cx| {
                    this.find_step(false, window, cx);
                }))
            })
            .when(menu_flags.docs.len() >= 2, |this| {
                this.on_action(cx.listener(|this, _: &PrevTab, window, cx| {
                    this.switch_tab(-1, window, cx);
                }))
                .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                    this.switch_tab(1, window, cx);
                }))
            })
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_drop(cx.listener(Self::on_external_drop))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .opacity(live_opacity)
                    .child(title_el)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(0.))
                            .w_full()
                            .flex()
                            .flex_row()
                            .child(activity_el)
                            .when_some(sidebar_el, |this, el| this.child(el))
                            .child(editor_el)
                            .when_some(resize_handle_el, |this, el| this.child(el)),
                    )
                    .child(status_el),
            );

        if self.quick_open.is_some() {
            let overlay = self.render_quick_open(palette, cx);
            root = root.child(overlay);
        }

        if self.palette.is_some() {
            let overlay = self.render_command_palette(window, palette, cx);
            root = root.child(overlay);
        }

        if self.tabs_dropdown {
            root = root.child(editor_area::render_tabs_dropdown(self, palette, cx));
        }

        if self.word_count_panel {
            root = root.child(self.render_word_count_panel(palette, cx));
        }

        // 偏好设置浮层：盖在文档与其他浮层之上、主题转场叠加层之下（转场时一起变暗）。
        if self.prefs.is_some() {
            root = root.child(self.render_prefs(window, palette, cx));
        }

        if let Some((transition, eased)) = active {
            let overlay_alpha = if transition.to_dark {
                1.0 - eased
            } else {
                1.0
            };
            let raw = transition.raw_progress(now);
            let frame_transition = transition.clone();
            root = root.child(
                // 叠加层不注册 hitbox，鼠标事件直接穿透到下面的新界面。
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .opacity(overlay_alpha)
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _cx| {
                                let paint_start = Instant::now();
                                let rects = transition::paint_overlay(
                                    window,
                                    &frame_transition,
                                    eased,
                                    bounds,
                                );
                                let paint_ms = paint_start.elapsed().as_secs_f32() * 1000.0;
                                let frame_ms = now.elapsed().as_secs_f32() * 1000.0;
                                let gap = gap_ms
                                    .map(|gap| format!("{gap:.1}ms"))
                                    .unwrap_or_else(|| "n/a".into());
                                log::debug!(
                                    "theme transition frame: raw={raw:.3} eased={eased:.3} alpha={overlay_alpha:.3} rects={rects} paint={paint_ms:.2}ms frame={frame_ms:.2}ms gap={gap}"
                                );
                                window.request_animation_frame();
                            },
                        )
                        .size_full(),
                    ),
            );
        }

        root
    }
}

