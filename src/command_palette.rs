//! 命令面板（⇧⌘P）：命令列表构建、模糊匹配与排序（纯逻辑，可单测）。
//!
//! 命令来自与原生菜单同一份数据 `menus::native_menus()`（含子菜单路径与
//! 启用状态），另补一条不在菜单里的内置命令（切换亮暗主题）。界面层把
//! `CommandAction` 映射成 gpui 动作实例并经 `window.dispatch_action` 派发——
//! 与菜单点击走同一套 `menu_flags` 条件挂载。

use crate::menus::{NativeAction, NativeMenuEntry, NativeMenuState};

/// 匹配质量：前缀 > 词边界 > 子序列。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchQuality {
    Subsequence = 1,
    WordBoundary = 2,
    Prefix = 3,
}

/// 命令要派发的动作：菜单命令（NativeAction）或面板内置命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandAction {
    Menu(NativeAction),
    /// 切换亮/暗主题（菜单数据里没有这项；⌥⇧⌘T / 活动栏按钮同一动作）。
    ToggleTheme,
}

/// 一条命令：显示名、菜单路径、快捷键文字、关键词与动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// 稳定 id（最近使用记录用）：`菜单路径|动作调试名`。
    pub id: String,
    /// 显示名（已剥掉嵌入的快捷键 token）。
    pub name: String,
    /// 所属菜单路径，如 `段落 › 表格 › 插入表格…`；内置命令为 `PdEditor`。
    pub path: String,
    /// 快捷键显示文本（按平台格式化；None = 无快捷键）。
    pub shortcut: Option<&'static str>,
    /// 额外关键词（中英文），匹配名与路径之外的手册词。
    pub keywords: &'static [&'static str],
    pub action: CommandAction,
}

/// 结果上限（防极端输入；界面列表再自行截断显示行数）。
pub const MATCH_LIMIT: usize = 100;

// ---- 命令构建 ----

/// 内置命令（不在菜单数据里的应用级命令）：切换亮暗主题。
fn builtin_commands(mac: bool) -> Vec<Command> {
    vec![Command {
        id: "PdEditor|ToggleTheme".to_string(),
        name: "切换亮暗主题".to_string(),
        path: "PdEditor".to_string(),
        shortcut: Some(if mac { "⌥⇧⌘T" } else { "Ctrl+Alt+Shift+T" }),
        keywords: &["主题", "深色", "浅色", "暗色", "亮色", "外观", "theme", "dark", "light"],
        action: CommandAction::ToggleTheme,
    }]
}

/// 各动作的搜索关键词（新增菜单命令时按需补充；匹配名与路径之外的手册词）。
fn keywords_for(action: &NativeAction) -> &'static [&'static str] {
    use NativeAction::*;
    match action {
        NewFile => &["新建文档", "创建", "new"],
        NewWindow => &["新窗口", "window"],
        OpenFile => &["打开文件", "open"],
        OpenFolder => &["打开目录", "工作区", "folder"],
        QuickOpen => &["快速打开", "文件名", "jump"],
        SaveFile => &["保存", "写盘", "save"],
        SaveAs => &["另存为", "save as"],
        SaveAll => &["全部保存", "save all"],
        ExportHtml => &["导出", "网页", "html"],
        ExportPdf => &["导出", "pdf"],
        ExportImage => &["导出", "截图", "长图", "png", "image"],
        Print => &["打印", "纸张", "print"],
        ImportPandoc(_) => &["导入", "转换", "import"],
        ExportPandoc(_) => &["导出", "转换", "export"],
        CustomExport(_) => &["自定义导出", "命令"],
        Quit => &["退出", "关闭应用", "quit"],
        Undo => &["撤销", "undo"],
        Redo => &["重做", "redo"],
        Find => &["查找", "搜索", "find"],
        Replace => &["替换", "查找替换", "replace"],
        SearchInFiles => &["跨文件搜索", "全文搜索", "全局搜索", "grep"],
        ToggleSourceMode => &["源码模式", "markdown 源码", "source"],
        ToggleSidebar => &["侧边栏", "文件树", "隐藏侧栏", "sidebar"],
        ShowFileTree => &["文件树", "资源管理器", "explorer"],
        ShowOutline => &["大纲", "标题树", "outline"],
        ToggleWordCount => &["字数", "统计", "字符数", "word count"],
        ZoomIn => &["放大", "字体大小", "zoom in"],
        ZoomOut => &["缩小", "字体大小", "zoom out"],
        ZoomReset => &["实际大小", "百分之百", "缩放", "zoom reset"],
        ToggleFocusMode => &["专注", "禅模式", "focus"],
        ToggleTypewriterMode => &["打字机", "滚动", "typewriter"],
        ToggleFullscreen => &["全屏", "fullscreen"],
        MinimizeWindow => &["最小化", "窗口"],
        ZoomWindow => &["最大化", "还原", "窗口"],
        CloseTab => &["关闭标签", "关掉"],
        CloseAllTabs => &["全部关闭", "关闭所有"],
        CloseWindow => &["关闭窗口"],
        PrevTab => &["上一个标签", "切换标签"],
        NextTab => &["下一个标签", "切换标签"],
        OpenSettings => &["偏好设置", "设置", "选项", "settings"],
        About => &["关于", "版本", "about"],
        MarkdownReference => &["语法参考", "帮助", "教程"],
        Bold => &["粗体", "加粗", "bold"],
        Italic => &["斜体", "italic"],
        Strikethrough => &["删除线", "strike"],
        Code => &["行内代码", "code"],
        Highlight => &["高亮", "标记", "highlight"],
        Link => &["超链接", "链接", "url", "link"],
        InsertImage => &["图片", "插入图片", "image"],
        PasteImage => &["粘贴图片", "剪贴板图片"],
        ClearStyles => &["清除样式", "去掉格式"],
        InsertTable => &["表格", "新建表格", "table"],
        ResizeTable => &["调整表格", "表格", "行列"],
        SetHeading(Some(1)) => &["一级", "一级标题", "heading", "h1"],
        SetHeading(Some(2)) => &["二级", "二级标题", "heading", "h2"],
        SetHeading(Some(3)) => &["三级", "三级标题", "heading", "h3"],
        SetHeading(Some(4)) => &["四级", "四级标题", "heading", "h4"],
        SetHeading(Some(5)) => &["五级", "五级标题", "heading", "h5"],
        SetHeading(Some(6)) => &["六级", "六级标题", "heading", "h6"],
        SetHeading(_) => &["正文", "取消标题", "paragraph"],
        PromoteHeading => &["提升标题", "升级", "标题级别"],
        DemoteHeading => &["降低标题", "降级", "标题级别"],
        ToggleQuote => &["引用", "blockquote"],
        ToggleBulletList => &["无序列表", "圆点列表", "bullet"],
        ToggleOrderedList => &["有序列表", "编号列表", "ordered"],
        ToggleTaskList => &["任务列表", "待办", "勾选", "todo"],
        ToggleCodeBlock => &["代码块", "围栏", "code block"],
        ToggleMathBlock => &["公式", "数学公式", "latex", "math"],
        TaskToggle => &["任务", "勾选", "切换勾选"],
        TaskDone => &["已完成", "打勾"],
        TaskUndone => &["未完成", "取消勾选"],
        IndentMore => &["增加缩进", "缩进"],
        OutdentList => &["减少缩进", "反缩进"],
        InsertParagraphAbove => &["上方插入段落"],
        InsertParagraphBelow => &["下方插入段落"],
        InsertRule => &["分割线", "水平线", "hr"],
        InsertFrontMatter => &["front matter", "元数据", "yaml"],
        Cut => &["剪切", "cut"],
        Copy => &["拷贝", "复制", "copy"],
        Paste => &["粘贴", "paste"],
        SelectAll => &["全选", "select all"],
        SelectParagraph => &["选中段落", "选择段落"],
        SelectLine => &["选中行", "选择行"],
        CopyAsPlainText => &["复制为纯文本"],
        CopyAsMarkdown => &["复制为 markdown"],
        CopyAsHtml => &["复制为 html", "复制代码"],
        FindNext => &["下一个匹配", "查找下一个"],
        FindPrev => &["上一个匹配", "查找上一个"],
        ClearRecentFiles => &["清除最近", "最近文件"],
        OpenRecentFile(_) => &["最近文件", "打开"],
        ActivateDocument(_) => &["切换文档", "标签"],
        FocusWindow(_) => &["切换窗口", "窗口"],
        RevealInFinder => &["显示位置", "所在文件夹", "reveal"],
        RenameActive => &["重命名", "改名"],
        MoveActive => &["移动", "移到"],
        DeleteActive => &["删除", "废纸篓"],
        CommandPalette => &["命令面板", "所有命令", "command palette"],
    }
}

/// 收集全部可用命令：`native_menus()` 的展开 + mac 应用菜单 + 内置命令。
/// 不可用（disabled）的条目不生成命令；按动作去重（同一动作在多个菜单出现时
/// 只留第一次出现，如 mac 应用菜单与文件菜单里的「退出」）。
pub fn collect_commands(state: &NativeMenuState, mac: bool) -> Vec<Command> {
    let mut out: Vec<Command> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 去重键 = 动作调试名（同一动作不同菜单路径视为同一命令）。
    let push = |command: Command, out: &mut Vec<Command>, seen: &mut std::collections::HashSet<String>| {
        if seen.insert(format!("{:?}", command.action)) {
            out.push(command);
        }
    };
    // mac 的应用菜单（关于 / 偏好设置 / 退出）不在 native_menus() 里，补进来；
    // 其条目在文件 / 帮助菜单里也有重复，去重逻辑保证只出现一次。
    if mac {
        let entries = crate::menus::app_menu();
        flatten_entries("PdEditor", &entries, mac, &mut |command| {
            push(command, &mut out, &mut seen)
        });
    }
    for menu in crate::menus::native_menus(state) {
        flatten_entries(menu.name, &menu.items, mac, &mut |command| {
            push(command, &mut out, &mut seen)
        });
    }
    for command in builtin_commands(mac) {
        push(command, &mut out, &mut seen);
    }
    out
}

/// 递归展开菜单条目；`prefix` 是到上一层为止的菜单路径。
fn flatten_entries(
    prefix: &str,
    entries: &[NativeMenuEntry],
    mac: bool,
    sink: &mut dyn FnMut(Command),
) {
    for entry in entries {
        match entry {
            NativeMenuEntry::Separator => {}
            NativeMenuEntry::Item {
                action,
                label,
                disabled,
                ..
            } => {
                if *disabled {
                    continue;
                }
                let name = crate::prefs::strip_embedded_shortcut(label);
                let path = format!("{prefix} › {name}");
                let id = format!("{path}|{action:?}");
                sink(Command {
                    id,
                    name,
                    path,
                    shortcut: crate::prefs::action_shortcut(action, mac),
                    keywords: keywords_for(action),
                    action: CommandAction::Menu(action.clone()),
                });
            }
            NativeMenuEntry::Submenu {
                label,
                items,
                disabled,
            } => {
                if *disabled {
                    continue;
                }
                flatten_entries(&format!("{prefix} › {label}"), items, mac, sink);
            }
        }
    }
}

// ---- 匹配与排序 ----

fn is_separator(ch: char) -> bool {
    matches!(ch, ' ' | '›' | '>' | '/' | '\\' | '-' | '_' | '.' | '(' | '[' | ':' | '·')
}

fn lower_chars(text: &str) -> Vec<char> {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// 在 `text`（已小写化的字符序列）里匹配查询，返回（质量, 命中的字符下标）。
fn match_text(query: &[char], text: &[char]) -> Option<(MatchQuality, Vec<usize>)> {
    if query.is_empty() {
        return None;
    }
    if text.len() < query.len() {
        return None;
    }
    // 前缀。
    if text.starts_with(query) {
        return Some((MatchQuality::Prefix, (0..query.len()).collect()));
    }
    // 词边界（任意分隔符之后，含开头；跳过开头情形已被前缀覆盖一部分，
    // 但前缀要求整词从 0 开始，这里允许出现在任何分隔符后）。
    for start in 0..=(text.len() - query.len()) {
        if start > 0 && !is_separator(text[start - 1]) {
            continue;
        }
        if text[start..start + query.len()] == query[..] {
            let positions = (start..start + query.len()).collect();
            return Some((MatchQuality::WordBoundary, positions));
        }
    }
    // 子序列（贪心取最早命中；连续命中也按子序列计）。
    let mut positions = Vec::with_capacity(query.len());
    let mut qi = 0usize;
    for (index, &ch) in text.iter().enumerate() {
        if qi < query.len() && ch == query[qi] {
            positions.push(index);
            qi += 1;
        }
    }
    if qi == query.len() {
        Some((MatchQuality::Subsequence, positions))
    } else {
        None
    }
}

/// 一条命令的匹配结果：整体质量（各字段最优）与显示名里的命中下标（仅名字命中时非空）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandMatch {
    pub quality: MatchQuality,
    /// 显示名（字符级）里被命中的下标，用于强调色加粗。
    pub name_positions: Vec<usize>,
}

/// 查询与命令是否匹配：依次尝试显示名、菜单路径、每个关键词，取最优质量。
pub fn match_command(query: &str, command: &Command) -> Option<CommandMatch> {
    let query = lower_chars(query.trim());
    if query.is_empty() {
        return None;
    }
    let name_chars = lower_chars(&command.name);
    let path_chars = lower_chars(&command.path);
    let mut best: Option<(MatchQuality, Vec<usize>, bool)> = None;
    // (质量, 名字命中下标, 命中在名字里)
    let consider = |candidate: Option<(MatchQuality, Vec<usize>)>,
                    in_name: bool,
                    best: &mut Option<(MatchQuality, Vec<usize>, bool)>| {
        if let Some((quality, positions)) = candidate {
            let better = best
                .as_ref()
                .map(|(current, _, _)| quality > *current)
                .unwrap_or(true);
            if better {
                let name_positions = in_name.then_some(positions).unwrap_or_default();
                *best = Some((quality, name_positions, in_name));
            }
        }
    };
    consider(match_text(&query, &name_chars), true, &mut best);
    consider(match_text(&query, &path_chars), false, &mut best);
    for keyword in command.keywords {
        let chars = lower_chars(keyword);
        consider(match_text(&query, &chars), false, &mut best);
    }
    best.map(|(quality, name_positions, _)| CommandMatch {
        quality,
        name_positions,
    })
}

/// 过滤并排序：空查询 = 全部命令按「最近使用优先、其余按菜单顺序」；
/// 非空查询 = 只留命中的，按（质量降序、最近使用优先、菜单顺序）。
/// 返回命令下标。
pub fn ranked(commands: &[Command], query: &str, recent: &[String]) -> Vec<usize> {
    let query = query.trim();
    let recency_rank = |command: &Command| -> usize {
        recent
            .iter()
            .position(|id| *id == command.id)
            .unwrap_or(usize::MAX)
    };
    let mut scored: Vec<(usize, usize, usize)> = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let rank = recency_rank(command);
        match match_command(query, command) {
            Some(m) => scored.push((m.quality as usize, rank, index)),
            None if query.is_empty() => scored.push((0, rank, index)),
            None => {}
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    scored.truncate(MATCH_LIMIT);
    scored.into_iter().map(|(_, _, index)| index).collect()
}

#[cfg(test)]
mod tests {
    // 注意：不要 use super::*（gpui 生成的巨型 IconName 枚举会让 rustc 递归溢出）。
    use crate::command_palette::{
        builtin_commands, collect_commands, match_command, ranked, Command, CommandAction,
        MatchQuality,
    };
    use crate::menus::{NativeAction, NativeMenuState};
    use crate::prefs::shortcut_groups;
    use std::path::PathBuf;

    fn enabled_state() -> NativeMenuState {
        use crate::menus::MenuDoc;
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
            can_insert_table: true,
            format_bold: false,
            format_italic: false,
            format_strike: false,
            format_code: false,
            format_highlight: false,
            format_link: false,
            has_active_block: true,
            heading_level: Some(2),
            is_plain_paragraph: false,
            is_quote: false,
            is_ordered_list: false,
            is_unordered_list: false,
            is_task_list: false,
            is_code_block: false,
            can_task_state: true,
            can_indent: true,
            can_heading_ops: true,
            can_list_ops: true,
            can_quote_ops: true,
            can_code_ops: true,
            can_math_ops: true,
            in_table: false,
            is_math_block: false,
            sidebar_panel_is_outline: false,
            word_count_open: false,
            focus_mode: false,
            typewriter_mode: false,
            docs: vec![MenuDoc { id: 1, title: "a.md".into() }],
            active_doc: Some(1),
            recent_files: Vec::new(),
            custom_exports: Vec::new(),
            windows: Vec::new(),
        }
    }

    fn find_by_name<'a>(commands: &'a [Command], name: &str) -> &'a Command {
        commands
            .iter()
            .find(|command| command.name == name)
            .unwrap_or_else(|| panic!("命令不存在: {name}"))
    }

    #[test]
    fn commands_expand_from_menus_over_fifty_with_paths() {
        let commands = collect_commands(&enabled_state(), true);
        assert!(commands.len() > 50, "命令数应 > 50，实际 {}", commands.len());
        // 子菜单路径被完整展开。
        let table = find_by_name(&commands, "插入表格…");
        assert_eq!(table.path, "段落 › 表格 › 插入表格…");
        let export = find_by_name(&commands, "导出 HTML…");
        assert_eq!(export.path, "文件 › 导出 › 导出 HTML…");
        // mac 应用菜单条目也在（去重后只出现一次）。
        assert_eq!(
            commands
                .iter()
                .filter(|command| command.name == "退出 PdEditor")
                .count(),
            1
        );
        let prefs = find_by_name(&commands, "偏好设置…");
        assert_eq!(prefs.path, "PdEditor › 偏好设置…");
        // 内置主题命令存在。
        let theme = find_by_name(&commands, "切换亮暗主题");
        assert_eq!(theme.action, CommandAction::ToggleTheme);
    }

    #[test]
    fn unavailable_commands_are_excluded() {
        let mut state = enabled_state();
        state.has_active_doc = false;
        state.has_active_block = false;
        state.can_format = false;
        let commands = collect_commands(&state, true);
        assert!(
            commands.iter().all(|command| command.name != "存储"),
            "无文档时「存储」不应出现"
        );
        assert!(
            commands.iter().all(|command| command.name != "加粗"),
            "无焦点时「加粗」不应出现"
        );
        // 始终可用的命令仍在。
        assert!(commands.iter().any(|command| command.name == "新建"));
    }

    #[test]
    fn chinese_keywords_and_english_queries_match() {
        let commands = collect_commands(&enabled_state(), true);
        // 中文关键词命中内置主题命令。
        let theme = find_by_name(&commands, "切换亮暗主题");
        assert!(match_command("主题", theme).is_some());
        assert!(match_command("dark", theme).is_some());
        // 二级标题：中文数字关键词。
        let h2 = find_by_name(&commands, "2 级标题");
        assert!(match_command("二级标题", h2).is_some(), "二级标题关键词应命中");
        assert!(match_command("h2", h2).is_some());
        assert!(match_command("标题", h2).is_some());
        // 英文关键词命中。
        let save = find_by_name(&commands, "存储");
        assert!(match_command("save", save).is_some());
        // 完全无关的查询不命中任何命令。
        let hits: Vec<&Command> = commands
            .iter()
            .filter(|command| match_command("xyz", command).is_some())
            .collect();
        assert!(hits.is_empty(), "xyz 不应命中任何命令: {hits:?}");
    }

    #[test]
    fn quality_prefix_beats_word_boundary_beats_subsequence() {
        let make = |name: &'static str| Command {
            id: format!("{name}|x"),
            name: name.to_string(),
            path: "测试".to_string(),
            shortcut: None,
            keywords: &[],
            action: CommandAction::ToggleTheme,
        };
        let commands = vec![
            make("快速查找"),    // 子序列：出现在词中（前一个字符不是分隔符）
            make("智能 查找"),   // 词边界：分隔符之后
            make("查找和替换"),  // 前缀：从名字开头连续命中
        ];
        let order = ranked(&commands, "查找", &[]);
        assert_eq!(order, vec![2, 1, 0], "前缀 > 词边界 > 子序列: {order:?}");
        let q1 = match_command("查找", &commands[2]).unwrap();
        let q2 = match_command("查找", &commands[1]).unwrap();
        let q3 = match_command("查找", &commands[0]).unwrap();
        assert_eq!(q1.quality, MatchQuality::Prefix);
        assert_eq!(q2.quality, MatchQuality::WordBoundary);
        assert_eq!(q3.quality, MatchQuality::Subsequence);
        assert!(q1.quality > q2.quality && q2.quality > q3.quality);
    }

    #[test]
    fn recent_commands_sort_first_within_same_quality() {
        let commands = builtin_commands(true);
        let extra = Command {
            id: "PdEditor|其他".to_string(),
            name: "其他命令".to_string(),
            path: "PdEditor".to_string(),
            shortcut: None,
            keywords: &[],
            action: CommandAction::ToggleTheme,
        };
        let mut commands = commands;
        commands.push(extra);
        // 空查询：最近使用过的排最前。
        let order = ranked(&commands, "", &["PdEditor|其他".to_string()]);
        assert_eq!(order.first(), Some(&1));
        // 记录了主题命令后它排到最前。
        let order = ranked(&commands, "", &["PdEditor|ToggleTheme".to_string()]);
        assert_eq!(order.first(), Some(&0));
        // 相同质量下最近使用优先：两个都是词边界命中时，最近者在前。
        let a = Command {
            id: "PdEditor|甲".to_string(),
            name: "甲命令".to_string(),
            path: "PdEditor".to_string(),
            shortcut: None,
            keywords: &[],
            action: CommandAction::ToggleTheme,
        };
        let b = Command {
            id: "PdEditor|乙".to_string(),
            name: "乙命令".to_string(),
            path: "PdEditor".to_string(),
            shortcut: None,
            keywords: &[],
            action: CommandAction::ToggleTheme,
        };
        let pair = vec![a, b];
        let order = ranked(&pair, "命令", &["PdEditor|乙".to_string()]);
        assert_eq!(order, vec![1, 0]);
    }

    #[test]
    fn shortcut_text_follows_platform() {
        let mac_commands = collect_commands(&enabled_state(), true);
        let palette = find_by_name(&mac_commands, "命令面板");
        assert_eq!(palette.shortcut, Some("⇧⌘P"));
        let save = find_by_name(&mac_commands, "存储");
        assert_eq!(save.shortcut, Some("⌘S"));
        let other = collect_commands(&enabled_state(), false);
        let palette = find_by_name(&other, "命令面板");
        assert_eq!(palette.shortcut, Some("Ctrl+Shift+P"));
        assert!(palette.shortcut.unwrap().contains("Ctrl"));
        let theme = find_by_name(&other, "切换亮暗主题");
        assert_eq!(theme.shortcut, Some("Ctrl+Alt+Shift+T"));
        // 快捷键页（同一份格式化）也按平台区分。
        let mac_rows = shortcut_groups(true);
        let keys: Vec<&str> = mac_rows[0].rows.iter().map(|row| row.keys.as_str()).collect();
        assert!(keys.contains(&"⇧⌘P"), "快捷键页应包含命令面板 ⇧⌘P");
        let other_rows = shortcut_groups(false);
        let keys: Vec<&str> = other_rows[0].rows.iter().map(|row| row.keys.as_str()).collect();
        assert!(keys.contains(&"Ctrl+Shift+P"));
    }

    #[test]
    fn name_match_positions_are_char_indices() {
        let theme = &builtin_commands(true)[0];
        let m = match_command("主题", theme).unwrap();
        // 关键词命中的质量高于子序列；名字本身不含「主题」所以名字无高亮下标。
        assert!(m.name_positions.is_empty());
        // 名字本身命中时给出字符级下标（中文字符按字符计）。
        let m = match_command("切换", theme).unwrap();
        assert_eq!(m.name_positions, vec![0, 1]);
    }

    #[test]
    fn native_action_still_lists_command_palette_entry() {
        // 显示菜单第一项是命令面板（嵌入快捷键文案按 mac）。
        let state = enabled_state();
        let menus = crate::menus::native_menus(&state);
        let view = menus.iter().find(|menu| menu.name == "显示").unwrap();
        let first = &view.items[0];
        match first {
            crate::menus::NativeMenuEntry::Item { action, label, .. } => {
                assert_eq!(*action, NativeAction::CommandPalette);
                assert!(label.contains("命令面板"));
            }
            other => panic!("显示菜单第一项应是命令面板: {other:?}"),
        }
    }
}
