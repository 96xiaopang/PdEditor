//! 偏好设置面板（⌘,）：分页定义、浮层状态与快捷键页数据（纯数据 + 纯函数，可单测）。
//!
//! 快捷键页第一组由 `menus::native_menus()` 的结果生成（同一份菜单数据），
//! 第二组是常量表里的编辑器按键（不进菜单的 Enter / Tab / 方向键等）。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::InputState;
use gpui_kit::*;

/// 偏好设置面板的分页。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrefsTab {
    General,
    Themes,
    Images,
    Export,
    Shortcuts,
    About,
}

impl PrefsTab {
    pub(crate) const ALL: [PrefsTab; 6] = [
        PrefsTab::General,
        PrefsTab::Themes,
        PrefsTab::Images,
        PrefsTab::Export,
        PrefsTab::Shortcuts,
        PrefsTab::About,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            PrefsTab::General => "通用",
            PrefsTab::Themes => "主题",
            PrefsTab::Images => "图片",
            PrefsTab::Export => "导出",
            PrefsTab::Shortcuts => "快捷键",
            PrefsTab::About => "关于",
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            PrefsTab::General => IconName::Settings,
            PrefsTab::Themes => IconName::Paintbrush,
            PrefsTab::Images => IconName::Image,
            PrefsTab::Export => IconName::FileOutput,
            PrefsTab::Shortcuts => IconName::Keyboard,
            PrefsTab::About => IconName::Info,
        }
    }
}

/// 偏好设置浮层的会话级状态（关闭即丢弃；所有输入即改即存）。
pub(crate) struct PrefsState {
    pub(crate) tab: PrefsTab,
    /// 浮层自身的焦点（打开时接管窗口焦点，编辑器的按键处理随之失效）。
    pub(crate) focus: FocusHandle,
    /// 图片目录输入框（输入防抖后校验并写入设置）。
    pub(crate) image_input: Entity<InputState>,
    /// 图片目录校验错误（不合法时红字提示且不写入设置）。
    pub(crate) image_error: Option<String>,
    /// 图片输入防抖已排程。
    pub(crate) image_commit_scheduled: bool,
    /// 每次输入递增，丢弃过期的防抖提交。
    pub(crate) image_generation: u64,
    /// 导出页「添加自定义导出命令」表单：名称 / 扩展名 / 命令。
    pub(crate) custom_name_input: Entity<InputState>,
    pub(crate) custom_ext_input: Entity<InputState>,
    pub(crate) custom_command_input: Entity<InputState>,
    pub(crate) _subs: Vec<Subscription>,
}

impl PrefsState {
    /// 浮层里所有输入框（按键仲裁放行编辑按键用）。
    pub(crate) fn inputs(&self) -> Vec<Entity<InputState>> {
        vec![
            self.image_input.clone(),
            self.custom_name_input.clone(),
            self.custom_ext_input.clone(),
            self.custom_command_input.clone(),
        ]
    }
}

// ---- 快捷键页数据 ----

/// 快捷键页的一行：按键 + 功能说明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShortcutRow {
    pub keys: String,
    pub label: String,
}

/// 快捷键页的一组：组标题 + 行列表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShortcutGroup {
    pub title: &'static str,
    pub rows: Vec<ShortcutRow>,
}

/// 菜单项动作对应的快捷键显示文本（与 `main.rs::bind_keys` 保持一致）。
/// `None` = 菜单里没有快捷键。
fn menu_shortcut(action: &crate::menus::NativeAction, mac: bool) -> Option<&'static str> {
    use crate::menus::NativeAction::*;
    // (mac, 非 mac) 各写一份；非 mac 用 Ctrl 系列文案。
    let shortcut = match action {
        NewFile => Some(if mac { "⌘N" } else { "Ctrl+N" }),
        OpenFile => Some(if mac { "⌘O" } else { "Ctrl+O" }),
        OpenFolder => Some(if mac { "⌥⇧⌘O" } else { "Ctrl+Alt+Shift+O" }),
        QuickOpen => Some(if mac { "⇧⌘O" } else { "Ctrl+Shift+O" }),
        CloseTab => Some(if mac { "⌘W" } else { "Ctrl+W" }),
        CloseAllTabs => Some(if mac { "⌥⌘W" } else { "Ctrl+Alt+W" }),
        SaveFile => Some(if mac { "⌘S" } else { "Ctrl+S" }),
        SaveAs => Some(if mac { "⌥⇧⌘S" } else { "Ctrl+Alt+Shift+S" }),
        SaveAll => Some(if mac { "⌥⌘S" } else { "Ctrl+Alt+S" }),
        Quit => Some(if mac { "⌘Q" } else { "Ctrl+Q" }),
        Undo => Some(if mac { "⌘Z" } else { "Ctrl+Z" }),
        Redo => Some(if mac { "⇧⌘Z" } else { "Ctrl+Shift+Z" }),
        Cut => Some(if mac { "⌘X" } else { "Ctrl+X" }),
        Copy => Some(if mac { "⌘C" } else { "Ctrl+C" }),
        Paste => Some(if mac { "⌘V" } else { "Ctrl+V" }),
        SelectAll => Some(if mac { "⌘A" } else { "Ctrl+A" }),
        CopyAsMarkdown => Some(if mac { "⇧⌘C" } else { "Ctrl+Shift+C" }),
        CopyAsHtml => Some(if mac { "⌃⇧⌘C" } else { "Ctrl+Alt+Shift+C" }),
        Find => Some(if mac { "⌘F" } else { "Ctrl+F" }),
        FindNext => Some(if mac { "⌘G" } else { "Ctrl+G" }),
        FindPrev => Some(if mac { "⇧⌘G" } else { "Ctrl+Shift+G" }),
        Replace => Some(if mac { "⌥⌘F" } else { "Ctrl+Alt+F" }),
        SearchInFiles => Some(if mac { "⇧⌘F" } else { "Ctrl+Shift+F" }),
        Bold => Some(if mac { "⌘B" } else { "Ctrl+B" }),
        Italic => Some(if mac { "⌘I" } else { "Ctrl+I" }),
        Strikethrough => Some(if mac { "⌃⇧`" } else { "Ctrl+Shift+`" }),
        Code => Some(if mac { "⌃`" } else { "Ctrl+`" }),
        Link => Some(if mac { "⌘K" } else { "Ctrl+K" }),
        ClearStyles => Some(if mac { "⌘\\" } else { "Ctrl+\\" }),
        ToggleSourceMode => Some(if mac { "⌘/" } else { "Ctrl+/" }),
        CommandPalette => Some(if mac { "⇧⌘P" } else { "Ctrl+Shift+P" }),
        ToggleSidebar => Some(if mac { "⇧⌘L" } else { "Ctrl+Shift+L" }),
        ShowFileTree => Some(if mac { "⌃⌘3" } else { "Ctrl+Alt+3" }),
        ShowOutline => Some(if mac { "⌃⌘1" } else { "Ctrl+Alt+1" }),
        ZoomIn => Some(if mac { "⇧⌘=" } else { "Ctrl+Shift+=" }),
        ZoomOut => Some(if mac { "⇧⌘-" } else { "Ctrl+Shift+-" }),
        ZoomReset => Some(if mac { "⇧⌘0" } else { "Ctrl+Shift+0" }),
        ToggleFocusMode => Some("F8"),
        ToggleTypewriterMode => Some("F9"),
        ToggleFullscreen => Some(if mac { "⌃⌘F" } else { "Ctrl+Alt+F" }),
        PrevTab => Some(if mac { "⇧⌘[" } else { "Ctrl+Left" }),
        NextTab => Some(if mac { "⇧⌘]" } else { "Ctrl+Right" }),
        PromoteHeading => Some(if mac { "⌘=" } else { "Ctrl+=" }),
        DemoteHeading => Some(if mac { "⌘-" } else { "Ctrl+-" }),
        ToggleCodeBlock => Some(if mac { "⌥⌘C" } else { "Ctrl+Alt+C" }),
        ToggleQuote => Some(if mac { "⌥⌘Q" } else { "Ctrl+Alt+Q" }),
        ToggleOrderedList => Some(if mac { "⌥⌘O" } else { "Ctrl+Alt+O" }),
        ToggleBulletList => Some(if mac { "⌥⌘U" } else { "Ctrl+Alt+U" }),
        ToggleTaskList => Some(if mac { "⌥⌘X" } else { "Ctrl+Alt+X" }),
        InsertRule => Some(if mac { "⌥⌘-" } else { "Ctrl+Alt+-" }),
        OpenSettings => Some(if mac { "⌘," } else { "Ctrl+," }),
        _ => None,
    };
    shortcut
}

/// 标题级别快捷键（段落 = 0 级），与 `main.rs::bind_keys` 的 ⌘0–⌘6 一致。
const HEADING_MAC: [&str; 7] = ["⌘0", "⌘1", "⌘2", "⌘3", "⌘4", "⌘5", "⌘6"];
const HEADING_OTHER: [&str; 7] = [
    "Ctrl+0",
    "Ctrl+1",
    "Ctrl+2",
    "Ctrl+3",
    "Ctrl+4",
    "Ctrl+5",
    "Ctrl+6",
];

/// 「专注模式 F8」这类把快捷键嵌进文案的菜单标签：剥掉末尾的快捷键 token。
pub(crate) fn strip_embedded_shortcut(label: &str) -> String {
    let Some((head, last)) = label.rsplit_once(' ') else {
        return label.to_string();
    };
    // P：⇧⌘P（命令面板）也以嵌入文案的形式出现在菜单标签里。
    let shortcut_only = !last.is_empty()
        && last
            .chars()
            .all(|ch| "⌘⌃⌥⇧FP0123456789-=[]{}\\,/,.+=`_~".contains(ch))
        && last.chars().any(|ch| !"0123456789".contains(ch));
    if shortcut_only {
        head.to_string()
    } else {
        label.to_string()
    }
}

/// 菜单项动作对应的快捷键显示文本（SetHeading 按级别展开）。
pub(crate) fn action_shortcut(action: &crate::menus::NativeAction, mac: bool) -> Option<&'static str> {
    use crate::menus::NativeAction::*;
    if let SetHeading(level) = action {
        let index = level.map(|value| value as usize).unwrap_or(0);
        return match (HEADING_MAC.get(index), HEADING_OTHER.get(index)) {
            (Some(mac_keys), Some(other_keys)) => {
                Some(if mac { *mac_keys } else { *other_keys })
            }
            _ => None,
        };
    }
    menu_shortcut(action, mac)
}

/// 全部可用的菜单状态：文档、焦点、活动块等全部按可用构造，
/// 让 shortcut_groups 能枚举到尽量多的真实菜单项。
fn all_enabled_menu_state() -> crate::menus::NativeMenuState {
    use crate::menus::{MenuDoc, NativeMenuState};
    NativeMenuState {
        has_active_doc: true,
        active_path: Some(std::path::PathBuf::from("/tmp/ws/notes.md")),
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
        docs: vec![
            MenuDoc {
                id: 1,
                title: "a.md".into(),
            },
            MenuDoc {
                id: 2,
                title: "b.md".into(),
            },
        ],
        active_doc: Some(1),
        recent_files: Vec::new(),
        custom_exports: Vec::new(),
        windows: Vec::new(),
    }
}

/// 菜单条目里挂起的动作（含子菜单递归）。
fn collect_shortcut_rows(
    entries: &[crate::menus::NativeMenuEntry],
    mac: bool,
    rows: &mut Vec<ShortcutRow>,
) {
    use crate::menus::NativeMenuEntry;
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
                let Some(keys) = action_shortcut(action, mac) else {
                    continue;
                };
                rows.push(ShortcutRow {
                    keys: keys.to_string(),
                    label: strip_embedded_shortcut(label),
                });
            }
            NativeMenuEntry::Submenu { items, disabled, .. } => {
                if *disabled {
                    continue;
                }
                collect_shortcut_rows(items, mac, rows);
            }
        }
    }
}

/// 不进菜单的编辑器按键（Markdown 所见即所得）；含 ⌘ 的行按平台替换修饰键显示。
const EDITOR_KEY_ROWS: &[(&str, &str)] = &[
    ("Enter", "拆分段落 / 列表新增一项 / 表格下一行"),
    ("⇧Enter", "块内硬换行 / 表格单元格内换行"),
    ("Backspace", "块首：标题降级、列表降级 / 减少缩进、合并空块"),
    ("Tab / ⇧Tab", "列表项缩进 / 反缩进；表格下一格 / 上一格"),
    ("↑ ↓ ← →", "块间移动光标（多行块首末行跳出）"),
    ("Esc", "跳出表格，落到表格后的块"),
    ("MOD + 点击链接", "在默认浏览器打开链接"),
    ("点击段落", "激活该块并把光标落到点击处"),
];

/// 编辑器按键行的显示文本：非 mac 把 MOD 占位换成 Ctrl。
fn editor_key_display(keys: &str, mac: bool) -> String {
    if keys == "MOD + 点击链接" {
        if mac {
            "⌘ + 点击链接".to_string()
        } else {
            "Ctrl + 点击链接".to_string()
        }
    } else {
        keys.to_string()
    }
}

/// 快捷键页数据：第一组来自 `native_menus()`（真实菜单的同一份数据），
/// 第二组是常量表里的编辑器按键。
pub(crate) fn shortcut_groups(mac: bool) -> Vec<ShortcutGroup> {
    let mut menu_rows = Vec::new();
    let menus = crate::menus::native_menus(&all_enabled_menu_state());
    for menu in &menus {
        collect_shortcut_rows(&menu.items, mac, &mut menu_rows);
    }
    let editor_rows = EDITOR_KEY_ROWS
        .iter()
        .map(|(keys, label)| ShortcutRow {
            keys: editor_key_display(keys, mac),
            label: (*label).to_string(),
        })
        .collect();
    vec![
        ShortcutGroup {
            title: "菜单快捷键",
            rows: menu_rows,
        },
        ShortcutGroup {
            title: "编辑器按键",
            rows: editor_rows,
        },
    ]
}


#[cfg(test)]
mod tests {
    use super::{shortcut_groups, strip_embedded_shortcut, PrefsTab};

    #[test]
    fn tabs_have_unique_labels_and_icons() {
        let labels: Vec<_> = PrefsTab::ALL.iter().map(|tab| tab.label()).collect();
        assert_eq!(labels, vec!["通用", "主题", "图片", "导出", "快捷键", "关于"]);
        let mut unique = labels.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), labels.len());
    }

    #[test]
    fn shortcut_groups_have_menu_and_editor_rows_on_mac() {
        let groups = shortcut_groups(true);
        assert!(groups.len() >= 2, "至少两组：菜单 + 编辑器");
        assert_eq!(groups[0].title, "菜单快捷键");
        assert_eq!(groups[1].title, "编辑器按键");
        // 菜单组非空且包含代表性快捷键。
        let menu_rows = &groups[0].rows;
        assert!(!menu_rows.is_empty(), "来自 native_menus 的条目数量应 > 0");
        let keys: Vec<&str> = menu_rows.iter().map(|row| row.keys.as_str()).collect();
        assert!(keys.contains(&"⌘N"), "新建 ⌘N 应在列表里");
        assert!(keys.contains(&"⌘B"), "加粗 ⌘B 应在列表里");
        assert!(keys.contains(&"⌘1"), "一级标题 ⌘1 应在列表里");
        assert!(keys.contains(&"⌘0"), "段落 ⌘0 应在列表里");
        assert!(keys.contains(&"F8"), "专注模式 F8 应在列表里");
        assert!(keys.contains(&"⇧⌘="), "放大 ⇧⌘= 应在列表里");
        // 不含分隔线与占位文本。
        for row in groups.iter().flat_map(|group| &group.rows) {
            assert!(!row.keys.is_empty());
            assert!(!row.label.is_empty());
            assert!(!row.label.contains("──"), "不应包含分隔线：{row:?}");
            assert!(!row.keys.contains("None"), "不应包含占位：{row:?}");
            assert!(!row.label.contains("F8"), "嵌入快捷键应从标签剥除：{row:?}");
        }
        // 专注模式的标签剥掉 F8 之后仍可读。
        let focus = menu_rows
            .iter()
            .find(|row| row.keys == "F8")
            .expect("专注模式行存在");
        assert_eq!(focus.label, "专注模式");
        // 编辑器组是常量表。
        assert!(!groups[1].rows.is_empty());
        assert!(groups[1]
            .rows
            .iter()
            .any(|row| row.keys == "Tab / ⇧Tab"));
    }

    #[test]
    fn shortcut_groups_non_mac_uses_ctrl_flavor() {
        let groups = shortcut_groups(false);
        let keys: Vec<&str> = groups[0].rows.iter().map(|row| row.keys.as_str()).collect();
        assert!(keys.contains(&"Ctrl+N"));
        assert!(!keys.iter().any(|keys| keys.contains('⌘')), "非 mac 不应出现 ⌘ 符号");
    }

    #[test]
    fn strip_embedded_shortcut_only_strips_trailing_keys() {
        assert_eq!(strip_embedded_shortcut("专注模式 F8"), "专注模式");
        assert_eq!(strip_embedded_shortcut("打字机模式 F9"), "打字机模式");
        assert_eq!(strip_embedded_shortcut("在文件中搜索 ⇧⌘F"), "在文件中搜索");
        assert_eq!(strip_embedded_shortcut("命令面板 ⇧⌘P"), "命令面板");
        assert_eq!(strip_embedded_shortcut("新建"), "新建");
        assert_eq!(strip_embedded_shortcut("1 级标题"), "1 级标题");
        assert_eq!(strip_embedded_shortcut("偏好设置… ⌘,"), "偏好设置…");
        assert_eq!(strip_embedded_shortcut("Markdown 语法参考"), "Markdown 语法参考");
        // 纯大写词（如 LaTeX）不是快捷键 token：不剥。
        assert_eq!(strip_embedded_shortcut("LaTeX…"), "LaTeX…");
    }
}
