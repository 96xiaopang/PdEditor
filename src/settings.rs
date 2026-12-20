//! 设置持久化：`~/Library/Application Support/PdEditor/settings.json`（macOS）。
//!
//! 损坏或缺失时退回默认值；测试可用 `PD_EDITOR_SETTINGS_DIR` 指向临时目录。

use std::path::PathBuf;

use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::menus::RECENT_LIMIT;
use crate::shell::{
    EDITOR_ZOOM_MAX, EDITOR_ZOOM_MIN, SIDEBAR_DEFAULT_WIDTH, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH,
    WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH,
};
use crate::workspace::SidePanel;

const SETTINGS_DIR_ENV: &str = "PD_EDITOR_SETTINGS_DIR";
const APP_DIR_NAME: &str = "PdEditor";
pub(crate) const SETTINGS_FILE_NAME: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowRect {
    pub fn from_window_bounds(bounds: WindowBounds) -> Self {
        let rect = bounds.get_bounds();
        Self {
            x: rect.origin.x.as_f32(),
            y: rect.origin.y.as_f32(),
            width: rect.size.width.as_f32(),
            height: rect.size.height.as_f32(),
            maximized: matches!(bounds, WindowBounds::Maximized(_)),
        }
    }

    fn is_valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
            && self.width >= WINDOW_MIN_WIDTH
            && self.height >= WINDOW_MIN_HEIGHT
            && self.x.abs() < 100_000.0
            && self.y.abs() < 100_000.0
    }

    pub fn to_window_bounds(&self) -> Option<WindowBounds> {
        if !self.is_valid() {
            return None;
        }
        let bounds = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        Some(if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        })
    }
}

fn default_theme() -> String {
    "light".to_string()
}

fn default_theme_id() -> String {
    "builtin".to_string()
}

fn default_sidebar_width() -> f32 {
    SIDEBAR_DEFAULT_WIDTH
}

fn default_true() -> bool {
    true
}

fn default_sidebar_panel() -> SidePanel {
    SidePanel::Files
}

fn default_editor_zoom() -> f32 {
    1.0
}

/// 自定义导出命令（Typora 的 customExport）：菜单项文字 + 输出扩展名（可留空）
/// + 命令行（支持 `${outputPath}` / `${filename}` / `${docDir}` 占位符）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomExport {
    pub name: String,
    #[serde(default)]
    pub ext: String,
    pub command: String,
}

/// 自定义导出命令上限（菜单与设置面板都按这个数截断）。
pub const CUSTOM_EXPORT_LIMIT: usize = 20;

/// 命令面板最近执行的命令 id 上限（最新在前）。
pub const RECENT_COMMAND_LIMIT: usize = 20;
/// 自动保存延迟的合法范围（毫秒）：0 = 关闭，开启时 1–60 秒。
pub const AUTO_SAVE_DELAY_MAX_MS: u64 = 60_000;
pub const AUTO_SAVE_DELAY_MIN_MS: u64 = 1_000;

/// `custom_exports` 的容错解析：字段不是数组、某项缺字段或类型不对时
/// 跳过该项而不是让整个 settings.json 解析失败。
fn deserialize_custom_exports<'de, D>(deserializer: D) -> Result<Vec<CustomExport>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_custom_exports(&raw))
}

/// 从任意 JSON 值解析自定义导出命令列表：只收 `{ name, ext?, command }` 形状的
/// 对象项，name / command 必须是非空字符串，其余一律跳过。
fn parse_custom_exports(raw: &serde_json::Value) -> Vec<CustomExport> {
    let Some(items) = raw.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            continue;
        };
        let name = object
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .unwrap_or("");
        let command = object
            .get("command")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() || command.is_empty() {
            continue;
        }
        let ext = object
            .get("ext")
            .and_then(|value| value.as_str())
            .map(|text| text.trim().trim_start_matches('.').to_string())
            .unwrap_or_default();
        out.push(CustomExport {
            name: name.to_string(),
            ext,
            command: command.to_string(),
        });
        if out.len() >= CUSTOM_EXPORT_LIMIT {
            break;
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_theme")]
    pub theme: String,
    /// 浅色模式选中的主题 id（`"builtin"` 或 `<设置目录>/themes/` 下的文件名去扩展名）。
    #[serde(default = "default_theme_id")]
    pub theme_light: String,
    /// 深色模式选中的主题 id。
    #[serde(default = "default_theme_id")]
    pub theme_dark: String,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default = "default_true")]
    pub sidebar_visible: bool,
    /// 侧边栏当前面板（文件树 / 大纲）。
    #[serde(default = "default_sidebar_panel")]
    pub sidebar_panel: SidePanel,
    #[serde(default)]
    pub window: Option<WindowRect>,
    /// 最近打开的文件，最新在前，上限 20；构建菜单时再过滤已不存在的路径。
    #[serde(default)]
    pub recent_files: Vec<PathBuf>,
    /// 编辑器缩放系数（Markdown 排版与纯文本字号，0.8–2.0）。
    #[serde(default = "default_editor_zoom")]
    pub editor_zoom: f32,
    /// 启动时是否恢复上次会话（默认 true；带路径参数启动时始终不恢复）。
    #[serde(default = "default_true")]
    pub restore_session: bool,
    /// 图片保存目录（相对文档所在目录，支持 `${filename}` 与 `${date}`；不写即 `assets/`）。
    #[serde(default)]
    pub image_folder: Option<String>,
    /// 自定义导出命令（「文件 › 导出」子菜单底部逐项列出）。
    #[serde(default, deserialize_with = "deserialize_custom_exports")]
    pub custom_exports: Vec<CustomExport>,
    /// 命令面板最近执行的命令 id（最新在前，上限 20）。
    #[serde(default)]
    pub recent_commands: Vec<String>,
    /// 停止输入后自动保存的延迟毫秒（0 = 关闭；开启时 1000–60000）。
    #[serde(default)]
    pub auto_save_delay_ms: u64,
    /// 切换到其它应用 / 窗口失焦时自动保存（仅对已保存过的文件生效）。
    #[serde(default)]
    pub auto_save_on_blur: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            theme_light: default_theme_id(),
            theme_dark: default_theme_id(),
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            sidebar_visible: true,
            sidebar_panel: default_sidebar_panel(),
            window: None,
            recent_files: Vec::new(),
            editor_zoom: default_editor_zoom(),
            restore_session: true,
            image_folder: None,
            custom_exports: Vec::new(),
            recent_commands: Vec::new(),
            auto_save_delay_ms: 0,
            auto_save_on_blur: false,
        }
    }
}

impl Settings {
    fn sanitize(&mut self) {
        if !self.sidebar_width.is_finite() {
            self.sidebar_width = SIDEBAR_DEFAULT_WIDTH;
        }
        self.sidebar_width = self.sidebar_width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
        if !self.editor_zoom.is_finite() {
            self.editor_zoom = 1.0;
        }
        self.editor_zoom = self.editor_zoom.clamp(EDITOR_ZOOM_MIN, EDITOR_ZOOM_MAX);
        if self.theme != "light" && self.theme != "dark" {
            self.theme = default_theme();
        }
        // 主题 id：空值回退内置；不存在的 id 在启动时由主题模块回退内置。
        if self.theme_light.trim().is_empty() {
            self.theme_light = default_theme_id();
        }
        if self.theme_dark.trim().is_empty() {
            self.theme_dark = default_theme_id();
        }
        if self.window.as_ref().is_some_and(|rect| !rect.is_valid()) {
            self.window = None;
        }
        let mut seen = std::collections::HashSet::new();
        self.recent_files
            .retain(|path| !path.as_os_str().is_empty() && seen.insert(path.clone()));
        self.recent_files.truncate(RECENT_LIMIT);
        // 自定义导出命令：丢弃空项并截断（解析端已容错，这里兜底）。
        self.custom_exports
            .retain(|entry| !entry.name.trim().is_empty() && !entry.command.trim().is_empty());
        self.custom_exports.truncate(CUSTOM_EXPORT_LIMIT);
        // 命令面板最近命令：去重、截断。
        let mut seen_ids = std::collections::HashSet::new();
        self.recent_commands
            .retain(|id| !id.trim().is_empty() && seen_ids.insert(id.clone()));
        self.recent_commands.truncate(RECENT_COMMAND_LIMIT);
        // 自动保存延迟：0 = 关闭；其余收敛到 1–60 秒（非法值回退关闭）。
        if self.auto_save_delay_ms != 0 && self.auto_save_delay_ms < AUTO_SAVE_DELAY_MIN_MS {
            self.auto_save_delay_ms = 0;
        }
        if self.auto_save_delay_ms > AUTO_SAVE_DELAY_MAX_MS {
            self.auto_save_delay_ms = AUTO_SAVE_DELAY_MAX_MS;
        }
    }

    /// 记录一次成功打开或另存为：去重、最新在前、上限 20。
    pub fn record_recent_file(&mut self, path: &PathBuf) {
        self.recent_files.retain(|existing| existing != path);
        self.recent_files.insert(0, path.clone());
        self.recent_files.truncate(RECENT_LIMIT);
    }

    /// 清除最近文件。
    pub fn clear_recent_files(&mut self) {
        self.recent_files.clear();
    }

    /// 记录一次命令面板执行：去重、最新在前、上限 20。
    pub fn record_recent_command(&mut self, id: &str) {
        self.recent_commands.retain(|existing| existing != id);
        self.recent_commands.insert(0, id.to_string());
        self.recent_commands.truncate(RECENT_COMMAND_LIMIT);
    }

    /// 重命名 / 移动后同步最近文件里的旧路径。
    pub fn remap_recent_path(&mut self, old: &std::path::Path, new: &std::path::Path) {
        for path in &mut self.recent_files {
            if path == old {
                *path = new.to_path_buf();
            } else if let Ok(rest) = path.strip_prefix(old) {
                *path = new.join(rest);
            }
        }
    }

    /// 删除后移除最近文件里的对应路径（含其子路径）。
    pub fn remove_recent_path(&mut self, path: &std::path::Path) {
        self.recent_files
            .retain(|existing| existing != path && existing.strip_prefix(path).is_err());
    }
}

fn settings_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(SETTINGS_DIR_ENV)
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    dirs::data_dir().map(|dir| dir.join(APP_DIR_NAME))
}

/// 设置目录（也是会话与崩溃快照的落盘位置）。
pub fn data_dir() -> Option<PathBuf> {
    settings_dir()
}

fn settings_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join(SETTINGS_FILE_NAME))
}

pub fn load() -> Settings {
    load_from_path(settings_path().as_deref())
}

/// 设置文件备份名：解析失败时把原文件改名保留，避免用户手改出错后被静默覆盖。
const SETTINGS_BAK_FILE_NAME: &str = "settings.json.bak";

fn backup_corrupt_settings(path: &std::path::Path) {
    let bak = path.with_file_name(SETTINGS_BAK_FILE_NAME);
    match std::fs::rename(path, &bak) {
        Ok(()) => log::warn!(
            "corrupt settings {} moved to {}",
            path.display(),
            bak.display()
        ),
        Err(err) => log::warn!("failed to back up corrupt settings {}: {err}", path.display()),
    }
}

/// 从指定路径加载设置（`None` 视为缺失，返回默认值）；解析失败时先把原文件
/// 改名为 `settings.json.bak` 再退回默认值，第一次写入不会覆盖用户手改的内容。
fn load_from_path(path: Option<&std::path::Path>) -> Settings {
    let Some(path) = path else {
        return Settings::default();
    };
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<Settings>(&raw) {
            Ok(mut settings) => {
                settings.sanitize();
                settings
            }
            Err(err) => {
                log::warn!(
                    "failed to parse settings {} ({err}); using defaults",
                    path.display()
                );
                backup_corrupt_settings(path);
                Settings::default()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(err) => {
            log::warn!(
                "failed to read settings {} ({err}); using defaults",
                path.display()
            );
            Settings::default()
        }
    }
}

pub fn save(settings: &Settings) {
    let Some(dir) = settings_dir() else {
        return;
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        log::warn!("failed to create settings dir {}: {err}", dir.display());
        return;
    }
    let path = dir.join(SETTINGS_FILE_NAME);
    let json = match serde_json::to_string_pretty(settings) {
        Ok(json) => json,
        Err(err) => {
            log::warn!("failed to serialize settings: {err}");
            return;
        }
    };
    if let Err(err) = std::fs::write(&path, json) {
        log::warn!("failed to write settings {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{RECENT_LIMIT, Settings};
    use std::path::PathBuf;

    #[test]
    fn recent_files_record_dedup_newest_first_and_limit() {
        let mut settings = Settings::default();
        for index in 0..25 {
            settings.record_recent_file(&PathBuf::from(format!("/tmp/f{index}.md")));
        }
        assert_eq!(settings.recent_files.len(), RECENT_LIMIT);
        assert_eq!(settings.recent_files[0], PathBuf::from("/tmp/f24.md"));
        assert_eq!(settings.recent_files[19], PathBuf::from("/tmp/f5.md"));
        settings.record_recent_file(&PathBuf::from("/tmp/f5.md"));
        assert_eq!(settings.recent_files.len(), RECENT_LIMIT);
        assert_eq!(settings.recent_files[0], PathBuf::from("/tmp/f5.md"));
        // 去重后长度不增。
        assert_eq!(
            settings
                .recent_files
                .iter()
                .filter(|path| **path == PathBuf::from("/tmp/f5.md"))
                .count(),
            1
        );
    }

    #[test]
    fn recent_files_old_settings_without_field_loads_and_sanitizes() {
        let json = r#"{"theme":"dark","sidebar_width":280.0,"sidebar_visible":false}"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert!(settings.recent_files.is_empty());
        let mut settings = Settings {
            recent_files: vec![
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/a"),
                PathBuf::new(),
            ],
            ..Settings::default()
        };
        settings.sanitize();
        assert_eq!(
            settings.recent_files,
            vec![PathBuf::from("/a"), PathBuf::from("/b")]
        );
    }

    #[test]
    fn new_session_and_image_folder_fields_load() {
        // 旧设置文件没有这两个字段：按默认值加载（restore_session=true、image_folder=None）。
        let old: Settings =
            serde_json::from_str(r#"{"theme":"light","sidebar_width":300.0}"#).unwrap();
        assert!(old.restore_session);
        assert_eq!(old.image_folder, None);
        // 新字段正常解析。
        let new: Settings = serde_json::from_str(
            r#"{"restore_session":false,"image_folder":"./${filename}.assets"}"#,
        )
        .unwrap();
        assert!(!new.restore_session);
        assert_eq!(new.image_folder.as_deref(), Some("./${filename}.assets"));
    }

    #[test]
    fn recent_files_remap_and_remove() {        let mut settings = Settings {
            recent_files: vec![
                PathBuf::from("/ws/a.md"),
                PathBuf::from("/ws/dir/b.md"),
                PathBuf::from("/other/c.md"),
            ],
            ..Settings::default()
        };
        settings.remap_recent_path(std::path::Path::new("/ws/a.md"), std::path::Path::new("/ws/x.md"));
        settings.remap_recent_path(std::path::Path::new("/ws/dir"), std::path::Path::new("/ws/newdir"));
        assert_eq!(
            settings.recent_files,
            vec![
                PathBuf::from("/ws/x.md"),
                PathBuf::from("/ws/newdir/b.md"),
                PathBuf::from("/other/c.md"),
            ]
        );
        settings.remove_recent_path(std::path::Path::new("/ws/newdir"));
        assert_eq!(
            settings.recent_files,
            vec![PathBuf::from("/ws/x.md"), PathBuf::from("/other/c.md")]
        );
    }

    #[test]
    fn corrupt_settings_file_is_backed_up_and_defaults_load() {
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-settings-test-{}-corrupt",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(super::SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"theme":tru"#).unwrap();
        let settings = super::load_from_path(Some(&path));
        // 解析失败：退回默认值，原文件改名为 .bak 保留原始内容。
        assert_eq!(settings, Settings::default());
        let bak = dir.join(super::SETTINGS_BAK_FILE_NAME);
        assert_eq!(
            std::fs::read_to_string(&bak).unwrap(),
            r#"{"theme":tru"#,
            "损坏文件应原样保留在 settings.json.bak"
        );
        assert!(!path.exists(), "settings.json 应已被改名");
        assert_eq!(
            std::fs::read_to_string(&bak).unwrap(),
            r#"{"theme":tru"#,
            ".bak 保留原始内容，首次写入不会覆盖用户手改的文件"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_settings_file_is_not_backed_up() {
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-settings-test-{}-valid",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(super::SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"theme":"dark","restore_session":false}"#).unwrap();
        let settings = super::load_from_path(Some(&path));
        assert_eq!(settings.theme, "dark");
        assert!(!settings.restore_session);
        assert!(!dir.join(super::SETTINGS_BAK_FILE_NAME).exists());
        assert!(path.exists(), "正常文件不应被改名");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_fields_are_ignored_on_load() {
        let json = r#"{"theme":"light","future_field":{"nested":[1,2]}}"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.theme, "light");
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn settings_roundtrip_preserves_fields() {
        let mut settings = Settings::default();
        settings.theme = "dark".into();
        settings.sidebar_width = 300.0;
        settings.sidebar_visible = false;
        settings.restore_session = false;
        settings.image_folder = Some("./${filename}.assets".into());
        settings.editor_zoom = 1.21;
        settings.custom_exports = vec![super::CustomExport {
            name: "导出大写文本".into(),
            ext: "txt".into(),
            command: "tr a-z A-Z > ${outputPath}".into(),
        }];
        settings.record_recent_file(&PathBuf::from("/tmp/a.md"));
        settings.record_recent_file(&PathBuf::from("/tmp/b.md"));
        let json = serde_json::to_string(&settings).unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, settings);
        // 再走一遍 sanitize 不改变内容。
        let mut resanitized = parsed.clone();
        resanitized.sanitize();
        assert_eq!(resanitized, settings);
    }

    #[test]
    fn custom_exports_default_when_field_missing() {
        let old: Settings =
            serde_json::from_str(r#"{"theme":"light","sidebar_width":300.0}"#).unwrap();
        assert!(old.custom_exports.is_empty());
    }

    #[test]
    fn auto_save_and_recent_commands_default_off() {
        // 旧设置文件没有这些字段：全部按默认值（自动保存关闭、最近命令为空）。
        let old: Settings =
            serde_json::from_str(r#"{"theme":"light","sidebar_width":300.0}"#).unwrap();
        assert!(old.recent_commands.is_empty());
        assert_eq!(old.auto_save_delay_ms, 0);
        assert!(!old.auto_save_on_blur);
    }

    #[test]
    fn auto_save_fields_roundtrip_and_sanitize() {
        let mut settings = Settings::default();
        settings.auto_save_delay_ms = 2_000;
        settings.auto_save_on_blur = true;
        settings.record_recent_command("文件/存储");
        settings.record_recent_command("显示/切换亮暗主题");
        settings.record_recent_command("文件/存储");
        assert_eq!(
            settings.recent_commands,
            vec!["文件/存储".to_string(), "显示/切换亮暗主题".to_string()]
        );
        let json = serde_json::to_string(&settings).unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, settings);
        // 越界延迟收敛：低于 1 秒视为关闭、高于 60 秒封顶。
        let mut low = settings.clone();
        low.auto_save_delay_ms = 200;
        low.sanitize();
        assert_eq!(low.auto_save_delay_ms, 0);
        let mut high = settings.clone();
        high.auto_save_delay_ms = 999_999;
        high.sanitize();
        assert_eq!(high.auto_save_delay_ms, super::AUTO_SAVE_DELAY_MAX_MS);
    }

    #[test]
    fn recent_commands_dedup_and_limit() {
        let mut settings = Settings::default();
        for index in 0..super::RECENT_COMMAND_LIMIT + 5 {
            settings.record_recent_command(&format!("cmd-{index}"));
        }
        assert_eq!(settings.recent_commands.len(), super::RECENT_COMMAND_LIMIT);
        assert_eq!(settings.recent_commands[0], "cmd-24");
        settings.record_recent_command("cmd-5");
        assert_eq!(settings.recent_commands.len(), super::RECENT_COMMAND_LIMIT);
        assert_eq!(settings.recent_commands[0], "cmd-5");
        assert_eq!(
            settings
                .recent_commands
                .iter()
                .filter(|id| **id == "cmd-5")
                .count(),
            1
        );
    }

    #[test]
    fn custom_exports_skip_broken_items_and_wrong_field_types() {
        // 正常项 + 缺 command + 类型不对 + 非对象项：只有合法项保留；ext 缺省为空、前导点剥掉。
        let json = r#"{
            "custom_exports": [
                {"name": "导出大写", "ext": ".txt", "command": "tr a-z A-Z > ${outputPath}"},
                {"name": "缺命令"},
                {"name": 42, "command": "x"},
                "not-an-object",
                {"name": "", "command": "echo"},
                {"name": "留空扩展名", "command": "cat > ${outputPath}"}
            ]
        }"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.custom_exports.len(), 2);
        assert_eq!(settings.custom_exports[0].ext, "txt");
        assert_eq!(settings.custom_exports[1].ext, "");
        assert_eq!(settings.custom_exports[1].name, "留空扩展名");

        // 字段整体类型不对（字符串 / 数字 / 对象）：当没有配置处理。
        for raw in [
            r#"{"custom_exports": "tr a-z A-Z"}"#,
            r#"{"custom_exports": 3}"#,
            r#"{"custom_exports": {"name": "x"}}"#,
        ] {
            let settings: Settings = serde_json::from_str(raw).unwrap();
            assert!(settings.custom_exports.is_empty(), "{raw}");
        }
    }

    #[test]
    fn custom_exports_truncated_to_limit() {
        let mut settings = Settings::default();
        for index in 0..super::CUSTOM_EXPORT_LIMIT + 5 {
            settings.custom_exports.push(super::CustomExport {
                name: format!("命令{index}"),
                ext: String::new(),
                command: format!("cat > {index}.txt"),
            });
        }
        settings.sanitize();
        assert_eq!(settings.custom_exports.len(), super::CUSTOM_EXPORT_LIMIT);
        // 空项被兜底清理。
        settings.custom_exports.push(super::CustomExport {
            name: "  ".into(),
            ext: String::new(),
            command: "x".into(),
        });
        settings.sanitize();
        assert_eq!(settings.custom_exports.len(), super::CUSTOM_EXPORT_LIMIT);
    }
}
