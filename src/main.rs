mod app;
mod auto_save;
mod bgtest;
mod command_palette;
mod document;
mod editor;
mod export;
mod images;
mod markdown;
mod menus;
mod pandoc;
mod prefs;
mod quick_open;
mod search;
mod session;
mod settings;
mod shell;
mod state;
mod theme;
mod timefmt;
mod workspace;

use std::path::PathBuf;

use app::{
    ActivateDocumentAction, Bold, ClearRecentFiles, ClearStyles, CloseAllTabs, CloseTab, CloseWindow,
    Code, CommandPalette, CopyAsHtml, CopyAsMarkdown, CopyAsPlainText, CustomExportAction,
    DeleteActive, DeleteEntry, DemoteHeading, ExportHtml, ExportPdf, ExportImage, Find, FindNext,
    FindPrev, FocusWindowAction, ImportFromTestPath, IndentMore, InsertFrontMatter, InsertImage,
    InsertParagraphAbove, InsertParagraphBelow, InsertRule, InsertTable, Italic, Link,
    MinimizeWindow, MoveActive, NewFile, NewWindow, NextTab, OutdentList, Print, OpenEntry,
    OpenFile, OpenFolder, OpenRecentFileAction, PasteImage, PrevTab, PromoteHeading, QuickOpen,
    Quit, RenameActive, RenameEntry, Replace, ResizeTable, RevealActiveInFinder, SaveAll, SaveAs,
    SaveFile, SearchInFiles, SelectLine, SelectNextEntry, SelectParagraph, SelectPrevEntry,
    SetHeadingAction, OpenSettings, ShowFileTree, ShowOutline, Strikethrough, TaskDone, TaskToggle,
    TaskUndone, ToggleBulletList, ToggleCodeBlock, ToggleFocusMode, ToggleFullscreen,
    ToggleMathBlock, ToggleOrderedList, ToggleQuote, ToggleSidebar, ToggleSourceMode,
    ToggleTaskList, ToggleTheme, ToggleTypewriterMode, ToggleWordCount, ZoomIn,
    ZoomOut, ZoomReset, ZoomWindow,
};
use gpui_kit::assets::AllAssets;
use gpui_kit::base::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::*;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let settings = settings::load();
    shell::set_editor_zoom(settings.editor_zoom);
    let cli_path = parse_cli_path();
    // 后台测试模式（PD_EDITOR_TEST_BG=1）：只看环境变量，可在 run 之前判断；
    // 真正的策略收紧在 run 闭包开头（打开任何窗口之前）执行。
    let bg = bgtest::enabled();
    let initial_mode = theme::ThemeMode::from_settings(&settings.theme)
        .unwrap_or(theme::ThemeMode::Light);
    // 多窗口会话：第一个窗口的位置取会话里窗口 0 的矩形（在屏幕外会被恢复流程
    // 拉回；v1 会话 / 无会话 / 带路径参数 / 关闭恢复时退回 settings.window）。
    // 后台测试模式不读会话位置：窗口一律放到所有显示器之外。
    let session_first_bounds = if !bg && cli_path.is_none() && settings.restore_session {
        settings::data_dir().and_then(|base| {
            session::load_session(&base).and_then(|file| {
                file.windows
                    .first()
                    .and_then(|window| window.bounds.as_ref())
                    .and_then(|rect| rect.to_window_bounds())
            })
        })
    } else {
        None
    };

    application().with_assets(AllAssets).run(move |cx| {
        // 后台测试模式最先收紧激活策略（辅助型 + Prohibited）：之后的
        // cx.activate / open_window 都不会抢前台或键盘焦点。
        bgtest::init(cx);
        gpui_kit::init(cx);
        // 等宽字族探测（Windows / Linux 上 Menlo 不存在，缺字族会让文本布局 panic）。
        shell::resolve_fonts(cx);
        // 应用级共享状态先于主题注册：theme::init 读取设置里选中的主题。
        cx.set_global(state::AppState::new(settings.clone()));
        theme::init(cx, initial_mode);
        // 公式转换的全局缓存（渲染与导出共用，见 markdown::math）。
        cx.set_global(crate::markdown::math::MathCache::default());
        bind_keys(cx);
        // 关闭窗口 = 退出：最后一个窗口关闭时结束进程（macOS 默认会留在后台），
        // 退出前由 Workbench 的关窗 / 退出路径写好会话。
        cx.set_quit_mode(gpui_kit::QuitMode::LastWindowClosed);
        cx.set_menus(app::build_gpui_menus(&menus::NativeMenuState::default()));

        let bounds = if bg {
            // 后台测试模式：窗口放在所有显示器之外（会话 / 设置的位置不参与）。
            bgtest::window_bounds(
                Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(
                        px(shell::WINDOW_DEFAULT_WIDTH),
                        px(shell::WINDOW_DEFAULT_HEIGHT),
                    ),
                ),
                cx,
            )
        } else {
            session_first_bounds
                .or_else(|| {
                    settings
                        .window
                        .as_ref()
                        .and_then(|rect| rect.to_window_bounds())
                })
                .unwrap_or_else(|| {
                    WindowBounds::centered(
                        None,
                        size(
                            px(shell::WINDOW_DEFAULT_WIDTH),
                            px(shell::WINDOW_DEFAULT_HEIGHT),
                        ),
                        cx,
                    )
                })
        };
        let options = WindowOptions {
            window_bounds: Some(bounds),
            // 后台模式：不取焦点、不上屏（AppKit 会把完全屏幕外的窗口约束回
            // 屏幕边缘留 40px 条；不上屏才能保证零可见）。
            focus: !bg,
            show: !bg,
            titlebar: Some(TitlebarOptions {
                title: Some("PdEditor".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(
                    px(shell::TRAFFIC_LIGHTS_X),
                    px(shell::TRAFFIC_LIGHTS_Y),
                )),
            }),
            app_owns_titlebar_drag: true,
            // Linux 请求客户端装饰（标题栏与窗口按钮自绘）；其余平台忽略。
            window_decorations: if cfg!(target_os = "linux") {
                Some(WindowDecorations::Client)
            } else {
                None
            },
            // 主题圆形动画约 700ms，不希望窗口未处于 key 状态时被 30fps 节流。
            inactive_frame_interval: None,
            window_min_size: Some(size(
                px(shell::WINDOW_MIN_WIDTH),
                px(shell::WINDOW_MIN_HEIGHT),
            )),
            app_id: Some("com.pdeditor.app".into()),
            ..Default::default()
        };

        // 启动即把应用带到前台（gpui 惯例；终端 / driver 启动的进程不会自动激活）。
        // 后台测试模式跳过：绝不抢前台。
        if !bg {
            cx.activate(true);
        }
        let cli_for_window = cli_path.clone();
        open_window(options, cx, move |window, cx| {
            cx.new(|cx| app::Workbench::new(window, cx, cli_for_window.clone()))
        })
        .detach_and_log_err(cx);
    });
}

fn parse_cli_path() -> Option<PathBuf> {
    let arg = std::env::args_os()
        .skip(1)
        .find(|arg| !arg.to_string_lossy().starts_with('-'))?;
    let path = PathBuf::from(arg);
    Some(path.canonicalize().unwrap_or(path))
}

fn bind_keys(cx: &mut App) {
    let mac = cx.platform_info().is_mac();
    let mut bindings = if mac {
        vec![
            KeyBinding::new("cmd-shift-n", NewWindow, Some("Workspace")),
            KeyBinding::new("cmd-n", NewFile, Some("Workspace")),
            // 关闭窗口 ⇧⌘W（⌘W 仍是关闭标签页）。
            KeyBinding::new("cmd-shift-w", CloseWindow, Some("Workspace")),
            KeyBinding::new("cmd-o", OpenFile, Some("Workspace")),
            KeyBinding::new("cmd-alt-shift-o", OpenFolder, Some("Workspace")),
            KeyBinding::new("cmd-shift-o", QuickOpen, Some("Workspace")),
            // 命令面板 ⇧⌘P：注册折叠形态 cmd-P（macOS 会把 shift 折进键名，真键盘上
            // 以 cmd-P 到达；driver 合成按键则按 cmd-shift-p 到达），两种形态都绑定。
            // 与打印 ⌘P 是不同的 keystroke，⇧⌘P 不会触发打印。
            KeyBinding::new("cmd-shift-p", CommandPalette, Some("Workspace")),
            KeyBinding::new("cmd-P", CommandPalette, Some("Workspace")),
            KeyBinding::new("cmd-s", SaveFile, Some("Workspace")),
            KeyBinding::new("cmd-alt-shift-s", SaveAs, Some("Workspace")),
            // 打印 ⌘P（编辑器聚焦时由其拦截器放行给工作区动作；偏好设置浮层打开时被吞掉）。
            KeyBinding::new("cmd-p", Print, Some("Workspace")),
            KeyBinding::new("cmd-alt-s", SaveAll, Some("Workspace")),
            KeyBinding::new("cmd-w", CloseTab, Some("Workspace")),
            KeyBinding::new("cmd-alt-w", CloseAllTabs, Some("Workspace")),
            KeyBinding::new("cmd-q", Quit, Some("Workspace")),
            // 偏好设置 ⌘,（浮层打开时再按一次关闭；编辑器聚焦时由其拦截器放行）。
            KeyBinding::new("cmd-,", OpenSettings, Some("Workspace")),
            KeyBinding::new("cmd-shift-l", ToggleSidebar, Some("Workspace")),
            // 源码模式主快捷键 ⌘/，⌘E 保留为别名（主绑定在前，菜单提示取 ⌘/）。
            KeyBinding::new("cmd-/", ToggleSourceMode, Some("Workspace")),
            KeyBinding::new("cmd-e", ToggleSourceMode, Some("Workspace")),
            KeyBinding::new("cmd-shift-c", CopyAsMarkdown, Some("Workspace")),
            KeyBinding::new("cmd-ctrl-shift-c", CopyAsHtml, Some("Workspace")),
            KeyBinding::new("cmd-shift-[", PrevTab, Some("Workspace")),
            KeyBinding::new("ctrl-left", PrevTab, Some("Workspace")),
            KeyBinding::new("cmd-shift-]", NextTab, Some("Workspace")),
            KeyBinding::new("ctrl-right", NextTab, Some("Workspace")),
            KeyBinding::new("cmd-ctrl-3", ShowFileTree, Some("Workspace")),
            KeyBinding::new("cmd-ctrl-1", ShowOutline, Some("Workspace")),
            KeyBinding::new("cmd-ctrl-f", ToggleFullscreen, Some("Workspace")),
            // ⇧⌘F 跨文件搜索（编辑器内部的 kit 搜索由 Workbench 按键拦截器提前接管）。
            KeyBinding::new("cmd-shift-f", SearchInFiles, Some("Workspace")),
            KeyBinding::new("f8", ToggleFocusMode, Some("Workspace")),
            KeyBinding::new("f9", ToggleTypewriterMode, Some("Workspace")),
            KeyBinding::new("cmd-alt-shift-t", ToggleTheme, Some("Workspace")),
        ]
    } else {
        vec![
            KeyBinding::new("ctrl-shift-n", NewWindow, Some("Workspace")),
            KeyBinding::new("ctrl-n", NewFile, Some("Workspace")),
            KeyBinding::new("ctrl-shift-w", CloseWindow, Some("Workspace")),
            KeyBinding::new("ctrl-o", OpenFile, Some("Workspace")),
            KeyBinding::new("ctrl-alt-shift-o", OpenFolder, Some("Workspace")),
            KeyBinding::new("ctrl-shift-o", QuickOpen, Some("Workspace")),
            KeyBinding::new("ctrl-shift-p", CommandPalette, Some("Workspace")),
            KeyBinding::new("ctrl-s", SaveFile, Some("Workspace")),
            KeyBinding::new("ctrl-alt-shift-s", SaveAs, Some("Workspace")),
            KeyBinding::new("ctrl-p", Print, Some("Workspace")),
            KeyBinding::new("ctrl-alt-s", SaveAll, Some("Workspace")),
            KeyBinding::new("ctrl-w", CloseTab, Some("Workspace")),
            KeyBinding::new("ctrl-alt-w", CloseAllTabs, Some("Workspace")),
            KeyBinding::new("ctrl-q", Quit, Some("Workspace")),
            KeyBinding::new("ctrl-,", OpenSettings, Some("Workspace")),
            KeyBinding::new("ctrl-shift-l", ToggleSidebar, Some("Workspace")),
            KeyBinding::new("ctrl-/", ToggleSourceMode, Some("Workspace")),
            KeyBinding::new("ctrl-e", ToggleSourceMode, Some("Workspace")),
            KeyBinding::new("ctrl-shift-c", CopyAsMarkdown, Some("Workspace")),
            KeyBinding::new("ctrl-alt-shift-c", CopyAsHtml, Some("Workspace")),
            KeyBinding::new("ctrl-shift-[", PrevTab, Some("Workspace")),
            KeyBinding::new("ctrl-left", PrevTab, Some("Workspace")),
            KeyBinding::new("ctrl-shift-]", NextTab, Some("Workspace")),
            KeyBinding::new("ctrl-right", NextTab, Some("Workspace")),
            KeyBinding::new("ctrl-alt-3", ShowFileTree, Some("Workspace")),
            KeyBinding::new("ctrl-alt-1", ShowOutline, Some("Workspace")),
            KeyBinding::new("ctrl-alt-f", ToggleFullscreen, Some("Workspace")),
            KeyBinding::new("ctrl-shift-f", SearchInFiles, Some("Workspace")),
            KeyBinding::new("f8", ToggleFocusMode, Some("Workspace")),
            KeyBinding::new("f9", ToggleTypewriterMode, Some("Workspace")),
            KeyBinding::new("ctrl-alt-shift-t", ToggleTheme, Some("Workspace")),
        ]
    };

    // 格式与查找替换快捷键（Workspace 上下文；焦点不在编辑器时动作处理器直接忽略）。
    let format_bindings = if mac {
        vec![
            KeyBinding::new("cmd-b", Bold, Some("Workspace")),
            KeyBinding::new("cmd-i", Italic, Some("Workspace")),
            KeyBinding::new("ctrl-shift-`", Strikethrough, Some("Workspace")),
            KeyBinding::new("ctrl-`", Code, Some("Workspace")),
            KeyBinding::new("cmd-k", Link, Some("Workspace")),
            KeyBinding::new("cmd-\\", ClearStyles, Some("Workspace")),
            KeyBinding::new("cmd-f", Find, Some("Workspace")),
            KeyBinding::new("cmd-g", FindNext, Some("Workspace")),
            KeyBinding::new("cmd-shift-g", FindPrev, Some("Workspace")),
            KeyBinding::new("cmd-alt-f", Replace, Some("Workspace")),
        ]
    } else {
        vec![
            KeyBinding::new("ctrl-b", Bold, Some("Workspace")),
            KeyBinding::new("ctrl-i", Italic, Some("Workspace")),
            KeyBinding::new("ctrl-shift-`", Strikethrough, Some("Workspace")),
            KeyBinding::new("ctrl-`", Code, Some("Workspace")),
            KeyBinding::new("ctrl-k", Link, Some("Workspace")),
            KeyBinding::new("ctrl-\\", ClearStyles, Some("Workspace")),
            KeyBinding::new("ctrl-f", Find, Some("Workspace")),
            KeyBinding::new("ctrl-g", FindNext, Some("Workspace")),
            KeyBinding::new("ctrl-shift-g", FindPrev, Some("Workspace")),
            KeyBinding::new("ctrl-alt-f", Replace, Some("Workspace")),
        ]
    };
    bindings.extend(format_bindings);

    // 段落菜单：标题级别 / 提升 / 降低 / 引用 / 列表 / 任务 / 代码块 / 分割线。
    // ⌘0–⌘6 在编辑器内由 MarkdownView 拦截处理，这里注册让原生菜单能显示并触发快捷键。
    let heading_bindings: Vec<KeyBinding> = if mac {
        let mut out: Vec<KeyBinding> = (0u8..=6)
            .map(|level| {
                let keystroke: &str = Box::leak(format!("cmd-{level}").into_boxed_str());
                KeyBinding::new(
                    keystroke,
                    SetHeadingAction {
                        level: (level > 0).then_some(level),
                    },
                    Some("Workspace"),
                )
            })
            .collect();
        out.extend([
            KeyBinding::new("cmd-=", PromoteHeading, Some("Workspace")),
            KeyBinding::new("cmd--", DemoteHeading, Some("Workspace")),
            KeyBinding::new("cmd-alt-c", ToggleCodeBlock, Some("Workspace")),
            // 公式块 ⌥⌘B（对齐 Typora；此前未被占用）。
            KeyBinding::new("cmd-alt-b", ToggleMathBlock, Some("Workspace")),
            KeyBinding::new("cmd-alt-q", ToggleQuote, Some("Workspace")),
            KeyBinding::new("cmd-alt-o", ToggleOrderedList, Some("Workspace")),
            KeyBinding::new("cmd-alt-u", ToggleBulletList, Some("Workspace")),
            KeyBinding::new("cmd-alt-x", ToggleTaskList, Some("Workspace")),
            KeyBinding::new("cmd-alt--", InsertRule, Some("Workspace")),
            // 缩放：⇧⌘= 在 macOS 上实际产生的 keystroke 是 cmd-+（shift 被折叠进键名）。
            KeyBinding::new("cmd-shift-=", ZoomIn, Some("Workspace")),
            KeyBinding::new("cmd-+", ZoomIn, Some("Workspace")),
            KeyBinding::new("cmd-shift--", ZoomOut, Some("Workspace")),
            KeyBinding::new("cmd-_", ZoomOut, Some("Workspace")),
            KeyBinding::new("cmd-shift-0", ZoomReset, Some("Workspace")),
            KeyBinding::new("cmd-)", ZoomReset, Some("Workspace")),
        ]);
        out
    } else {
        let mut out: Vec<KeyBinding> = (0u8..=6)
            .map(|level| {
                let keystroke: &str = Box::leak(format!("ctrl-{level}").into_boxed_str());
                KeyBinding::new(
                    keystroke,
                    SetHeadingAction {
                        level: (level > 0).then_some(level),
                    },
                    Some("Workspace"),
                )
            })
            .collect();
        out.extend([
            KeyBinding::new("ctrl-=", PromoteHeading, Some("Workspace")),
            KeyBinding::new("ctrl--", DemoteHeading, Some("Workspace")),
            KeyBinding::new("ctrl-alt-c", ToggleCodeBlock, Some("Workspace")),
            KeyBinding::new("ctrl-alt-q", ToggleQuote, Some("Workspace")),
            KeyBinding::new("ctrl-alt-o", ToggleOrderedList, Some("Workspace")),
            KeyBinding::new("ctrl-alt-u", ToggleBulletList, Some("Workspace")),
            KeyBinding::new("ctrl-alt-x", ToggleTaskList, Some("Workspace")),
            KeyBinding::new("ctrl-alt--", InsertRule, Some("Workspace")),
            KeyBinding::new("ctrl-shift-=", ZoomIn, Some("Workspace")),
            KeyBinding::new("ctrl-shift--", ZoomOut, Some("Workspace")),
            KeyBinding::new("ctrl-shift-0", ZoomReset, Some("Workspace")),
        ]);
        out
    };
    bindings.extend(heading_bindings);

    // 编辑菜单快捷键复用 gpui-base 的 Input 动作类型；同时以 Workspace 上下文绑定，
    // 让 macOS 原生菜单能显示并触发快捷键（编辑器聚焦时仍由 Input 的动作处理器执行）。
    let (undo, redo, cut, copy, paste, select_all) = if mac {
        (
            "cmd-z",
            "cmd-shift-z",
            "cmd-x",
            "cmd-c",
            "cmd-v",
            "cmd-a",
        )
    } else {
        (
            "ctrl-z",
            "ctrl-shift-z",
            "ctrl-x",
            "ctrl-c",
            "ctrl-v",
            "ctrl-a",
        )
    };
    bindings.extend([
        KeyBinding::new(undo, Undo, Some("Workspace")),
        KeyBinding::new(redo, Redo, Some("Workspace")),
        KeyBinding::new(cut, Cut, Some("Workspace")),
        KeyBinding::new(copy, Copy, Some("Workspace")),
        KeyBinding::new(paste, Paste, Some("Workspace")),
        KeyBinding::new(select_all, SelectAll, Some("Workspace")),
    ]);
    // 资源管理器焦点下的键盘操作：F2 重命名、⌘⌫ / Ctrl+⌫ 删除、Enter 打开、↑↓ 移动选中。
    let (rename, delete, prev, next, open) = ("f2", if mac { "cmd-backspace" } else { "ctrl-backspace" }, "up", "down", "enter");
    bindings.extend([
        KeyBinding::new(rename, RenameEntry, Some("Explorer")),
        KeyBinding::new(delete, DeleteEntry, Some("Explorer")),
        KeyBinding::new(prev, SelectPrevEntry, Some("Explorer")),
        KeyBinding::new(next, SelectNextEntry, Some("Explorer")),
        KeyBinding::new(open, OpenEntry, Some("Explorer")),
    ]);

    // 仅开发验证用：PD_EDITOR_TEST_HOOKS=1 时给无快捷键的菜单动作临时绑定组合键。
    if cfg!(debug_assertions) && std::env::var_os("PD_EDITOR_TEST_HOOKS").is_some() {
        bindings.extend([
            KeyBinding::new("ctrl-alt-shift-p", CopyAsPlainText, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-r", RenameActive, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-m", MoveActive, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-d", DeleteActive, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-f", RevealActiveInFinder, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-e", ExportHtml, Some("TestHooks")),
            // 导出 PDF 测试钩子：配合 PD_EDITOR_TEST_EXPORT_PDF 直接落盘，跳过系统保存面板。
            KeyBinding::new("ctrl-alt-shift-w", ExportPdf, Some("TestHooks")),
            // 打印测试钩子：与真实 ⌘P 同一渲染与打印操作构造，配合
            // PD_EDITOR_TEST_PRINT_PATH 不显示面板、保存到指定路径。
            KeyBinding::new("ctrl-alt-shift-s", Print, Some("TestHooks")),
            // 导出图片测试钩子：配合 PD_EDITOR_TEST_EXPORT_IMAGE_PATH 直接落盘。
            KeyBinding::new("ctrl-alt-shift-t", ExportImage, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-a", SelectParagraph, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-b", SelectLine, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-1", ClearRecentFiles, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-u", MinimizeWindow, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-z", ZoomWindow, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-i", InsertImage, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-v", PasteImage, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-g", InsertTable, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-4", InsertRule, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-5", ToggleQuote, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-6", ToggleCodeBlock, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-7", ToggleBulletList, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-8", ToggleOrderedList, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-9", ToggleTaskList, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-j", ToggleWordCount, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-k", ShowOutline, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-l", InsertParagraphAbove, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-;", InsertParagraphBelow, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-y", InsertFrontMatter, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-,", ResizeTable, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-.", TaskToggle, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-/", TaskDone, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-h", TaskUndone, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-m", OutdentList, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-n", IndentMore, Some("TestHooks")),
            // 公式块 / 高亮的测试钩子（菜单无系统交互路径，端到端验证用）。
            KeyBinding::new("ctrl-alt-shift-1", ToggleMathBlock, Some("TestHooks")),
            KeyBinding::new("ctrl-alt-shift-2", app::Highlight, Some("TestHooks")),
            // 自定义导出测试钩子：跑第一个自定义导出命令，配合
            // PD_EDITOR_TEST_CUSTOM_EXPORT_PATH 直接落盘、跳过系统保存面板。
            KeyBinding::new("ctrl-alt-shift-x", CustomExportAction { index: 0 }, Some("TestHooks")),
            // 导入测试钩子：配合 PD_EDITOR_TEST_IMPORT_PATH 直接导入指定文件
            //（按扩展名推断格式）。
            KeyBinding::new("ctrl-alt-shift-c", ImportFromTestPath, Some("TestHooks")),
        ]);
        // pandoc 导出测试钩子：格式由 PD_EDITOR_TEST_EXPORT_PANDOC_FORMAT 选择，
        // 配合 PD_EDITOR_TEST_EXPORT_PANDOC 直接落盘、跳过系统保存面板。
        if let Ok(format) = std::env::var("PD_EDITOR_TEST_EXPORT_PANDOC_FORMAT") {
            let format = match format.as_str() {
                "odt" => crate::pandoc::PandocFormat::Odt,
                "epub" => crate::pandoc::PandocFormat::Epub,
                "rtf" => crate::pandoc::PandocFormat::Rtf,
                "latex" | "tex" => crate::pandoc::PandocFormat::Latex,
                _ => crate::pandoc::PandocFormat::Docx,
            };
            bindings.push(KeyBinding::new(
                "ctrl-alt-shift-o",
                app::ExportPandocAction { format },
                Some("TestHooks"),
            ));
        }
        // 自定义导出命令下标可由 PD_EDITOR_TEST_CUSTOM_EXPORT_INDEX 覆盖（验证失败 /
        // 超时命令用），默认跑第一项。
        if let Ok(index) = std::env::var("PD_EDITOR_TEST_CUSTOM_EXPORT_INDEX")
            && let Ok(index) = index.parse::<usize>()
        {
            bindings.push(KeyBinding::new(
                "ctrl-alt-shift-x",
                CustomExportAction { index },
                Some("TestHooks"),
            ));
        }
        if let Ok(path) = std::env::var("PD_EDITOR_TEST_RECENT") {
            bindings.push(KeyBinding::new(
                "ctrl-alt-shift-2",
                OpenRecentFileAction {
                    path: PathBuf::from(path),
                },
                Some("TestHooks"),
            ));
        }
        if let Ok(id) = std::env::var("PD_EDITOR_TEST_ACTIVATE_ID")
            && let Ok(id) = id.parse::<u64>()
        {
            bindings.push(KeyBinding::new(
                "ctrl-alt-shift-3",
                ActivateDocumentAction { id },
                Some("TestHooks"),
            ));
        }
        // 焦点窗口测试钩子：把 PD_EDITOR_TEST_FOCUS_WINDOW 指定的窗口带到最前。
        if let Ok(id) = std::env::var("PD_EDITOR_TEST_FOCUS_WINDOW")
            && let Ok(id) = id.parse::<u64>()
        {
            bindings.push(KeyBinding::new(
                "ctrl-alt-shift-0",
                FocusWindowAction { window_id: id },
                Some("TestHooks"),
            ));
        }
        // 焦点循环到下一个窗口（多窗口菜单跟随焦点验证用）。
        bindings.push(KeyBinding::new(
            "ctrl-alt-shift-0",
            app::FocusNextWindow,
            Some("TestHooks"),
        ));
        // 自动保存「失焦保存」的测试钩子：直接调用与窗口失焦同一个处理函数
        // （后台模式下窗口不会真正失焦，端到端验证用）。
        bindings.push(KeyBinding::new(
            "ctrl-alt-shift-q",
            app::TriggerBlurAutoSave,
            Some("TestHooks"),
        ));

    }
    cx.bind_keys(bindings);
}
