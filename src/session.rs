//! 会话恢复与崩溃快照：设置目录下的 `session.json` 与 `snapshots/`。
//!
//! - `session.json`（v2）：`{ version, clean, saved_at, windows: [...] }`，每个窗口记录
//!   窗口矩形、打开的标签（顺序、路径、活动标签、查看模式、光标）与侧边栏可见性/面板。
//!   启动时写 `clean: false`，正常退出写完整内容并标记 `clean: true`。
//!   读取时兼容 v1（没有 `version` / `windows` 字段的单窗口格式，按一个窗口处理）。
//! - `snapshots/<文档标识>.md`：有未保存修改的文档定时快照（原子写入：先写临时文件再 rename），
//!   `snapshots/index.json` 记录每个快照的路径、是否未命名、更新时间与内容/保存态哈希。
//! - 所有 IO 函数都以 `base_dir` 为参数（便于测试），实际目录由 `settings::data_dir()` 提供；
//!   文件损坏或解析失败一律按「没有数据」处理，不崩溃、不弹错。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::settings::WindowRect;

/// 会话文件名。
pub const SESSION_FILE_NAME: &str = "session.json";
/// 会话格式版本（v2 = 多窗口）。
pub const SESSION_VERSION: u64 = 2;
/// 快照目录名。
pub const SNAPSHOTS_DIR_NAME: &str = "snapshots";
/// 快照索引文件名。
pub const SNAPSHOT_INDEX_NAME: &str = "index.json";
/// 快照保留时长（超过后启动时清理）。
pub const SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// 定时快照间隔。
pub const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(20);

// ---- 数据结构 ----

/// 会话里记录的一个标签。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDoc {
    /// `None` 表示未命名文档。
    pub path: Option<PathBuf>,
    pub untitled_name: Option<String>,
    /// `"markdown"` 或 `"plain"`。
    pub kind: String,
    /// `"wysiwyg"` / `"source"`（仅 Markdown 文档）。
    pub view_mode: Option<String>,
    /// 光标行列（1 起始），尽力恢复。
    pub cursor: Option<(usize, usize)>,
}

/// 会话里记录的一个窗口（v2）：窗口矩形、标签与侧边栏状态。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowSession {
    /// 窗口位置与尺寸；v1 兼容读取（无位置信息）或恢复前未知时为 None。
    pub bounds: Option<WindowRect>,
    pub docs: Vec<SessionDoc>,
    /// 活动标签在 `docs` 中的下标。
    pub active: Option<usize>,
    pub sidebar_visible: bool,
    /// `"files"` / `"outline"` / `"search"`。
    pub sidebar_panel: Option<String>,
}

/// `session.json`（v2）的完整内容。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionFileV2 {
    /// 格式版本（当前 2）。
    pub version: u64,
    /// `true` = 上次正常退出。
    pub clean: bool,
    /// 最后一次写入时间（epoch 毫秒）。
    pub saved_at: u64,
    /// 打开的窗口（按创建顺序；最后一个窗口关闭退出时为空数组）。
    pub windows: Vec<WindowSession>,
}

/// v1 单窗口会话（读取旧格式用）：字段与 v2 的单个窗口一一对应。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SessionFileV1 {
    pub clean: bool,
    pub saved_at: u64,
    pub docs: Vec<SessionDoc>,
    pub active: Option<usize>,
    pub sidebar_visible: bool,
    pub sidebar_panel: Option<String>,
}

/// `snapshots/index.json` 里的一条快照记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    /// 快照文件名主干（不含扩展名）。
    pub key: String,
    /// `None` 表示未命名文档。
    pub path: Option<PathBuf>,
    pub untitled: bool,
    pub untitled_name: Option<String>,
    pub updated_at: u64,
    /// 上次保存内容的哈希（未命名文档为空文本哈希）。
    pub saved_hash: u64,
    /// 快照内容的哈希。
    pub text_hash: u64,
}

impl SnapshotEntry {
    /// 快照内容与磁盘保存态是否不同（决定是否进入恢复对话框）。
    pub fn is_modified(&self) -> bool {
        self.text_hash != self.saved_hash
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotIndex {
    pub entries: Vec<SnapshotEntry>,
}

impl SnapshotIndex {
    pub fn entry_mut(&mut self, key: &str) -> Option<&mut SnapshotEntry> {
        self.entries.iter_mut().find(|entry| entry.key == key)
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|entry| entry.key != key);
    }
}

// ---- 纯函数 ----

/// FNV-1a 64 位哈希：快照变更检测与文档标识。
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 文档标识（快照文件名主干）：路径文档按路径哈希，未命名文档按名称哈希。
pub fn doc_key(path: Option<&Path>, untitled_name: Option<&str>) -> String {
    match path {
        Some(path) => format!("p-{:016x}", fnv1a(path.to_string_lossy().as_bytes())),
        None => format!(
            "u-{:016x}",
            fnv1a(untitled_name.unwrap_or("未命名").as_bytes())
        ),
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

// ---- 路径 ----

pub fn session_path(base: &Path) -> PathBuf {
    base.join(SESSION_FILE_NAME)
}

pub fn snapshots_dir(base: &Path) -> PathBuf {
    base.join(SNAPSHOTS_DIR_NAME)
}

pub fn index_path(base: &Path) -> PathBuf {
    snapshots_dir(base).join(SNAPSHOT_INDEX_NAME)
}

pub fn snapshot_file(base: &Path, key: &str) -> PathBuf {
    snapshots_dir(base).join(format!("{key}.md"))
}

// ---- 读写 ----

/// 原子写入：先写同目录临时文件再 rename。
fn atomic_write(path: &Path, data: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    // 同一目录内的 rename，同一文件系统上原子生效。
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn parse_or_log<T: for<'de> Deserialize<'de>>(raw: &str, path: &Path, what: &str) -> Option<T> {
    match serde_json::from_str(raw) {
        Ok(value) => Some(value),
        Err(err) => {
            log::warn!("failed to parse {what} {} ({err}); ignoring", path.display());
            None
        }
    }
}

/// 读取会话文件（v2；兼容 v1 单窗口格式按一个窗口处理）；缺失或损坏返回 `None`。
pub fn load_session(base: &Path) -> Option<SessionFileV2> {
    let path = session_path(base);
    let raw = std::fs::read_to_string(&path).ok()?;
    parse_session(&raw, &path)
}

/// 解析会话内容：有 `windows` 数组按 v2 解析，否则按 v1 单窗口格式包成一个窗口。
fn parse_session(raw: &str, path: &Path) -> Option<SessionFileV2> {
    let value: serde_json::Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(err) => {
            log::warn!("failed to parse session {} ({err}); ignoring", path.display());
            return None;
        }
    };
    if value.get("windows").is_some_and(|windows| windows.is_array()) {
        return match serde_json::from_value::<SessionFileV2>(value) {
            Ok(file) => Some(file),
            Err(err) => {
                log::warn!("failed to parse session v2 {} ({err}); ignoring", path.display());
                None
            }
        };
    }
    // v1 单窗口格式：没有 version / windows 字段。
    match serde_json::from_value::<SessionFileV1>(value) {
        Ok(file) => {
            log::info!("session {} is v1 (single window); upgrading on next write", path.display());
            Some(SessionFileV2 {
                version: SESSION_VERSION,
                clean: file.clean,
                saved_at: file.saved_at,
                windows: vec![WindowSession {
                    bounds: None,
                    docs: file.docs,
                    active: file.active,
                    sidebar_visible: file.sidebar_visible,
                    sidebar_panel: file.sidebar_panel,
                }],
            })
        }
        Err(err) => {
            log::warn!("failed to parse session {} ({err}); ignoring", path.display());
            None
        }
    }
}

/// 写会话文件（始终 v2）。
pub fn write_session(base: &Path, file: &SessionFileV2) {
    match serde_json::to_string_pretty(file) {
        Ok(json) => {
            if let Err(err) = atomic_write(&session_path(base), &json) {
                log::warn!("failed to write session {}: {err}", session_path(base).display());
            }
        }
        Err(err) => log::warn!("failed to serialize session: {err}"),
    }
}

/// 启动时把上次会话标记为「非正常退出」：保留原有 windows，写回 `clean: false`；
/// 没有会话文件时写入空会话。
pub fn mark_unclean(base: &Path, previous: Option<&SessionFileV2>) {
    let mut file = previous.cloned().unwrap_or_else(|| SessionFileV2 {
        version: SESSION_VERSION,
        clean: false,
        saved_at: now_ms(),
        windows: Vec::new(),
    });
    file.clean = false;
    file.saved_at = now_ms();
    write_session(base, &file);
}

/// 读取快照索引；缺失或损坏返回空索引。
pub fn load_index(base: &Path) -> SnapshotIndex {
    let path = index_path(base);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse_or_log(&raw, &path, "snapshot index"))
        .unwrap_or_default()
}

/// 写快照索引。
pub fn write_index(base: &Path, index: &SnapshotIndex) {
    match serde_json::to_string_pretty(index) {
        Ok(json) => {
            if let Err(err) = atomic_write(&index_path(base), &json) {
                log::warn!("failed to write snapshot index: {err}");
            }
        }
        Err(err) => log::warn!("failed to serialize snapshot index: {err}"),
    }
}

/// 原子写入一个快照并更新索引条目（索引由调用方持有、在主线程落盘）。
pub fn save_snapshot(base: &Path, key: &str, text: &str) -> std::io::Result<()> {
    atomic_write(&snapshot_file(base, key), text)
}

/// 删除快照文件（忽略不存在）。
pub fn delete_snapshot(base: &Path, key: &str) {
    let _ = std::fs::remove_file(snapshot_file(base, key));
}

/// 读取快照内容。
pub fn read_snapshot(base: &Path, key: &str) -> Option<String> {
    std::fs::read_to_string(snapshot_file(base, key)).ok()
}

/// 清理超过保留期的快照文件；返回仍存在的键（供调用方修剪索引）。
pub fn cleanup_expired(base: &Path) {
    let dir = snapshots_dir(base);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now() - SNAPSHOT_MAX_AGE;
    for entry in entries.flatten() {
        if entry.path().extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let expired = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|modified| modified < cutoff)
            .unwrap_or(false);
        if expired && std::fs::remove_file(entry.path()).is_err() {
            log::warn!("failed to remove expired snapshot {}", entry.path().display());
        }
    }
}

// ---- 恢复计划 ----

/// 启动时的恢复计划。
#[derive(Clone, Debug)]
pub enum RestorePlan {
    /// 不恢复（无会话 / 会话为空）。
    None,
    /// 直接恢复上次的全部窗口。
    Direct(Box<SessionFileV2>),
    /// 上次非正常退出且有内容不同于保存态的快照：先弹恢复对话框（第二项为待确认快照）。
    Prompt(Box<SessionFileV2>, Vec<SnapshotEntry>),
}

/// 由上次会话与快照索引计算恢复计划（检查文件存在性，可在构造期调用）。
/// - 文档对应文件已不存在 → 跳过；
/// - 快照存在且内容与保存态一致（text_hash == saved_hash）→ 已是保存态，删除多余快照；
/// - 快照内容与保存态不同 → 进入恢复对话框列表；
/// - 过滤后没有任何文档的窗口整个跳过；全部窗口为空 → 当作没有会话。
pub fn plan_restore(base: &Path, session: Option<&SessionFileV2>, index: &SnapshotIndex) -> RestorePlan {
    let Some(file) = session else {
        return RestorePlan::None;
    };
    if file.windows.is_empty() {
        return RestorePlan::None;
    }
    let mut crash: Vec<SnapshotEntry> = Vec::new();
    for entry in &index.entries {
        if !snapshot_file(base, &entry.key).exists() {
            continue;
        }
        // 文档文件已不存在的快照直接丢弃（含未命名文档之外的悬空记录）。
        if let Some(path) = &entry.path {
            if !path.exists() {
                delete_snapshot(base, &entry.key);
                continue;
            }
        }
        if entry.is_modified() {
            crash.push(entry.clone());
        } else {
            // 已保存态的多余快照：删除，索引由调用方重建。
            delete_snapshot(base, &entry.key);
        }
    }
    let mut windows: Vec<WindowSession> = Vec::new();
    for mut window in file.windows.clone() {
        window
            .docs
            .retain(|doc| doc.path.as_deref().is_none_or(Path::exists));
        if window.docs.is_empty() {
            continue;
        }
        window.active = window
            .active
            .filter(|index| *index < window.docs.len())
            .or(Some(0));
        windows.push(window);
    }
    if windows.is_empty() {
        // 只剩丢失文件的标签：当作没有会话。
        return RestorePlan::None;
    }
    let mut file = file.clone();
    file.windows = windows;
    if crash.is_empty() {
        RestorePlan::Direct(Box::new(file))
    } else {
        RestorePlan::Prompt(Box::new(file), crash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-session-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn doc(path: Option<&str>) -> SessionDoc {
        SessionDoc {
            path: path.map(PathBuf::from),
            untitled_name: None,
            kind: "markdown".into(),
            view_mode: Some("wysiwyg".into()),
            cursor: None,
        }
    }

    fn window(docs: Vec<SessionDoc>, active: Option<usize>) -> WindowSession {
        WindowSession {
            bounds: None,
            docs,
            active,
            sidebar_visible: true,
            sidebar_panel: None,
        }
    }

    fn build_session(clean: bool, windows: Vec<WindowSession>) -> SessionFileV2 {
        SessionFileV2 {
            version: SESSION_VERSION,
            clean,
            saved_at: 1700000000000,
            windows,
        }
    }

    #[test]
    fn fnv1a_is_stable_and_discriminates() {
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), fnv1a(b"a"));
        assert_ne!(fnv1a(b"a"), fnv1a(b"b"));
        // 常见向量：FNV-1a("foobar") = 0x85944171f73967e8
        assert_eq!(fnv1a(b"foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn doc_key_is_stable_and_separates_path_and_untitled() {
        let path = Path::new("/tmp/ws/a.md");
        let key = doc_key(Some(path), None);
        assert_eq!(key, doc_key(Some(path), None));
        assert_eq!(key, format!("p-{:016x}", fnv1a("/tmp/ws/a.md".as_bytes())));
        let untitled = doc_key(None, Some("未命名-1"));
        assert_eq!(untitled, doc_key(None, Some("未命名-1")));
        assert_ne!(untitled, doc_key(None, Some("未命名-2")));
        assert_ne!(untitled, key);
    }

    #[test]
    fn session_v2_roundtrip_with_bounds_and_windows() {
        let base = temp_base("roundtrip");
        let file = build_session(true,
            vec![
                WindowSession {
                    bounds: Some(WindowRect {
                        x: 40.0,
                        y: 60.0,
                        width: 1200.0,
                        height: 800.0,
                        maximized: false,
                    }),
                    docs: vec![
                        SessionDoc {
                            path: Some(PathBuf::from("/tmp/ws/a.md")),
                            untitled_name: None,
                            kind: "markdown".into(),
                            view_mode: Some("source".into()),
                            cursor: Some((3, 12)),
                        },
                        SessionDoc {
                            path: None,
                            untitled_name: Some("未命名-1".into()),
                            kind: "markdown".into(),
                            view_mode: Some("wysiwyg".into()),
                            cursor: None,
                        },
                    ],
                    active: Some(1),
                    sidebar_visible: false,
                    sidebar_panel: Some("outline".into()),
                },
                WindowSession {
                    bounds: None,
                    docs: vec![doc(Some("/tmp/ws/b.md"))],
                    active: Some(0),
                    sidebar_visible: true,
                    sidebar_panel: Some("search".into()),
                },
            ],
        );
        write_session(&base, &file);
        let loaded = load_session(&base).unwrap();
        assert_eq!(loaded, file);
        assert_eq!(loaded.version, 2);
        assert_eq!(loaded.windows.len(), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn v1_session_file_is_read_as_single_window() {
        let base = temp_base("v1");
        // 旧的单窗口格式：顶层 docs / active / sidebar_*，没有 version / windows。
        let v1 = r#"{
            "clean": true,
            "saved_at": 1700000000000,
            "docs": [
                {"path": "/tmp/ws/a.md", "untitled_name": null, "kind": "markdown",
                 "view_mode": "source", "cursor": [2, 5]}
            ],
            "active": 0,
            "sidebar_visible": false,
            "sidebar_panel": "outline"
        }"#;
        std::fs::write(session_path(&base), v1).unwrap();
        let loaded = load_session(&base).unwrap();
        assert_eq!(loaded.version, SESSION_VERSION);
        assert!(loaded.clean);
        assert_eq!(loaded.windows.len(), 1);
        let window = &loaded.windows[0];
        assert!(window.bounds.is_none(), "v1 没有窗口位置信息");
        assert_eq!(window.docs.len(), 1);
        assert_eq!(window.active, Some(0));
        assert!(!window.sidebar_visible);
        assert_eq!(window.sidebar_panel.as_deref(), Some("outline"));
        // plan_restore 接受 v1 内容（文档文件不存在时跳过 → 空计划）。
        assert!(matches!(
            plan_restore(&base, Some(&loaded), &SnapshotIndex::default()),
            RestorePlan::None
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupted_session_and_index_are_ignored() {
        let base = temp_base("corrupt");
        std::fs::write(session_path(&base), "{not json").unwrap();
        assert!(load_session(&base).is_none());
        std::fs::create_dir_all(snapshots_dir(&base)).unwrap();
        std::fs::write(index_path(&base), "]]]broken").unwrap();
        assert_eq!(load_index(&base), SnapshotIndex::default());
        // 空目录同样返回 None / 空索引。
        let base2 = temp_base("missing");
        assert!(load_session(&base2).is_none());
        assert_eq!(load_index(&base2), SnapshotIndex::default());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&base2);
    }

    #[test]
    fn mark_unclean_preserves_docs_and_flips_flag() {
        let base = temp_base("unclean");
        let file = build_session(true,
            vec![window(vec![doc(Some("/tmp/ws/a.md"))], Some(0))],
        );
        write_session(&base, &file);
        mark_unclean(&base, Some(&file));
        let loaded = load_session(&base).unwrap();
        assert!(!loaded.clean);
        assert_eq!(loaded.windows, file.windows);
        // 没有会话文件时写入空会话（clean=false、windows 为空数组）。
        let base2 = temp_base("unclean-fresh");
        mark_unclean(&base2, None);
        let loaded = load_session(&base2).unwrap();
        assert!(!loaded.clean);
        assert!(loaded.windows.is_empty());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&base2);
    }

    #[test]
    fn snapshot_atomic_write_and_read() {
        let base = temp_base("snapshot-io");
        let key = doc_key(None, Some("未命名-1"));
        save_snapshot(&base, &key, "# 崩溃前的内容\n").unwrap();
        assert_eq!(read_snapshot(&base, &key).unwrap(), "# 崩溃前的内容\n");
        // 临时文件不应残留。
        let tmp = snapshot_file(&base, &key).with_extension("tmp");
        assert!(!tmp.exists());
        // 覆盖写也走 rename。
        save_snapshot(&base, &key, "第二版").unwrap();
        assert_eq!(read_snapshot(&base, &key).as_deref(), Some("第二版"));
        delete_snapshot(&base, &key);
        assert!(read_snapshot(&base, &key).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cleanup_expired_removes_only_old_snapshots() {
        let base = temp_base("cleanup");
        let old_key = "p-old";
        let new_key = "p-new";
        save_snapshot(&base, old_key, "旧").unwrap();
        save_snapshot(&base, new_key, "新").unwrap();
        // 把旧快照的 mtime 拨到 8 天前。
        let old_path = snapshot_file(&base, old_key);
        let eight_days_ago = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
        let file_time = std::fs::FileTimes::new().set_modified(eight_days_ago);
        std::fs::File::options()
            .write(true)
            .open(&old_path)
            .unwrap()
            .set_times(file_time)
            .unwrap();
        // 索引记录两个条目。
        let mut index = SnapshotIndex {
            entries: vec![
                SnapshotEntry {
                    key: old_key.into(),
                    path: Some(PathBuf::from("/tmp/ws/old.md")),
                    untitled: false,
                    untitled_name: None,
                    updated_at: 1,
                    saved_hash: 2,
                    text_hash: 3,
                },
                SnapshotEntry {
                    key: new_key.into(),
                    path: None,
                    untitled: true,
                    untitled_name: Some("未命名-1".into()),
                    updated_at: 2,
                    saved_hash: 0,
                    text_hash: 9,
                },
            ],
        };
        write_index(&base, &index);
        cleanup_expired(&base);
        assert!(read_snapshot(&base, old_key).is_none(), "过期快照应被清理");
        assert!(read_snapshot(&base, new_key).is_some(), "新快照应保留");
        // 索引修剪：去掉文件已不存在的条目。
        index
            .entries
            .retain(|entry| snapshot_file(&base, &entry.key).exists());
        write_index(&base, &index);
        assert_eq!(load_index(&base).entries.len(), 1);
        assert_eq!(load_index(&base).entries[0].key, new_key);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn untitled_doc_is_restored_from_snapshot_as_modified() {
        let base = temp_base("untitled");
        let key = doc_key(None, Some("未命名-1"));
        let text = "崩溃前输入的文字";
        save_snapshot(&base, &key, text).unwrap();
        let index = SnapshotIndex {
            entries: vec![SnapshotEntry {
                key: key.clone(),
                path: None,
                untitled: true,
                untitled_name: Some("未命名-1".into()),
                updated_at: now_ms(),
                saved_hash: fnv1a(b""),
                text_hash: fnv1a(text.as_bytes()),
            }],
        };
        write_index(&base, &index);
        let session = build_session(false,
            vec![window(
                vec![SessionDoc {
                    path: None,
                    untitled_name: Some("未命名-1".into()),
                    kind: "markdown".into(),
                    view_mode: Some("wysiwyg".into()),
                    cursor: None,
                }],
                Some(0),
            )],
        );
        match plan_restore(&base, Some(&session), &index) {
            RestorePlan::Prompt(file, crash) => {
                assert_eq!(crash.len(), 1);
                assert_eq!(crash[0].key, key);
                assert!(crash[0].untitled);
                assert!(crash[0].is_modified());
                assert_eq!(file.windows.len(), 1);
            }
            other => panic!("expected Prompt, got {other:?}"),
        }
        // 快照内容可读回。
        assert_eq!(read_snapshot(&base, &key).as_deref(), Some(text));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clean_session_restores_directly_without_prompt() {
        let base = temp_base("direct");
        let ws = temp_base("direct-ws");
        let path = ws.join("a.md");
        std::fs::write(&path, "# 保存过的内容\n").unwrap();
        let session = build_session(true,
            vec![window(
                vec![SessionDoc {
                    path: Some(path.clone()),
                    untitled_name: None,
                    kind: "markdown".into(),
                    view_mode: Some("wysiwyg".into()),
                    cursor: Some((1, 1)),
                }],
                Some(0),
            )],
        );
        // 无快照：直接恢复。
        match plan_restore(&base, Some(&session), &SnapshotIndex::default()) {
            RestorePlan::Direct(file) => {
                assert!(file.clean);
                assert_eq!(file.windows.len(), 1);
                assert_eq!(file.windows[0].docs.len(), 1);
            }
            other => panic!("expected Direct, got {other:?}"),
        }
        // 有但内容与保存态一致的快照：同样直接恢复（多余快照被删）。
        let key = doc_key(Some(&path), None);
        save_snapshot(&base, &key, "# 保存过的内容\n").unwrap();
        let index = SnapshotIndex {
            entries: vec![SnapshotEntry {
                key,
                path: Some(path.clone()),
                untitled: false,
                untitled_name: None,
                updated_at: now_ms(),
                saved_hash: fnv1a("# 保存过的内容\n".as_bytes()),
                text_hash: fnv1a("# 保存过的内容\n".as_bytes()),
            }],
        };
        match plan_restore(&base, Some(&session), &index) {
            RestorePlan::Direct(_) => {}
            other => panic!("expected Direct, got {other:?}"),
        }
        assert!(read_snapshot(&base, "p-x").is_none());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn restore_session_disabled_means_no_plan_but_mark_unclean_still_runs() {
        // restore_session=false 的分支在 app 层：不消费会话、不弹对话框；
        // 这里只验证 mark_unclean 对损坏会话文件也安全。
        let base = temp_base("disabled");
        std::fs::write(session_path(&base), "{{{{").unwrap();
        mark_unclean(&base, load_session(&base).as_ref());
        let loaded = load_session(&base).unwrap();
        assert!(!loaded.clean);
        assert!(loaded.windows.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_files_are_dropped_from_plan() {
        let base = temp_base("missing-file");
        let ws = temp_base("missing-file-ws");
        let exists = ws.join("exists.md");
        std::fs::write(&exists, "x").unwrap();
        let gone = ws.join("gone.md");
        let session = build_session(false,
            vec![window(
                vec![doc(Some(&gone.to_string_lossy())), doc(Some(&exists.to_string_lossy()))],
                Some(0),
            )],
        );
        match plan_restore(&base, Some(&session), &SnapshotIndex::default()) {
            RestorePlan::Direct(file) => {
                assert_eq!(file.windows.len(), 1);
                assert_eq!(file.windows[0].docs.len(), 1);
                assert_eq!(file.windows[0].docs[0].path, Some(exists));
                assert_eq!(file.windows[0].active, Some(0), "活动下标重新夹紧");
            }
            other => panic!("expected Direct, got {other:?}"),
        }
        // 全部丢失 → 无会话。
        let all_gone = build_session(false, vec![window(vec![doc(Some(&gone.to_string_lossy()))], None)]);
        assert!(matches!(
            plan_restore(&base, Some(&all_gone), &SnapshotIndex::default()),
            RestorePlan::None
        ));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn multi_window_plan_keeps_order_and_per_window_active() {
        let base = temp_base("multi");
        let ws = temp_base("multi-ws");
        let a = ws.join("a.md");
        let b = ws.join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let file = build_session(true,
            vec![
                window(vec![doc(Some(&a.to_string_lossy())), doc(Some(&b.to_string_lossy()))], Some(1)),
                // 第二个窗口的文档全部丢失：整个窗口被跳过。
                window(vec![doc(Some("/gone/x.md"))], Some(0)),
                window(vec![doc(Some(&b.to_string_lossy()))], Some(0)),
            ],
        );
        match plan_restore(&base, Some(&file), &SnapshotIndex::default()) {
            RestorePlan::Direct(file) => {
                // 只保留还有文档的窗口，顺序不变。
                assert_eq!(file.windows.len(), 2);
                assert_eq!(file.windows[0].docs.len(), 2);
                assert_eq!(file.windows[0].active, Some(1));
                assert_eq!(file.windows[1].docs.len(), 1);
            }
            other => panic!("expected Direct, got {other:?}"),
        }
        // windows 为空的会话 → 无计划。
        assert!(matches!(
            plan_restore(&base, Some(&build_session(true, Vec::new())), &SnapshotIndex::default()),
            RestorePlan::None
        ));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn crash_entries_are_shared_across_windows() {
        let base = temp_base("multi-crash");
        let ws = temp_base("multi-crash-ws");
        let a = ws.join("a.md");
        let b = ws.join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let key_a = doc_key(Some(&a), None);
        save_snapshot(&base, &key_a, "崩溃的 A").unwrap();
        let key_b = doc_key(Some(&b), None);
        save_snapshot(&base, &key_b, "崩溃的 B").unwrap();
        let index = SnapshotIndex {
            entries: vec![
                SnapshotEntry {
                    key: key_a,
                    path: Some(a.clone()),
                    untitled: false,
                    untitled_name: None,
                    updated_at: now_ms(),
                    saved_hash: fnv1a(b"A"),
                    text_hash: fnv1a("崩溃的 A".as_bytes()),
                },
                SnapshotEntry {
                    key: key_b,
                    path: Some(b.clone()),
                    untitled: false,
                    untitled_name: None,
                    updated_at: now_ms(),
                    saved_hash: fnv1a(b"B"),
                    text_hash: fnv1a("崩溃的 B".as_bytes()),
                },
            ],
        };
        let file = build_session(false,
            vec![
                window(vec![doc(Some(&a.to_string_lossy()))], Some(0)),
                window(vec![doc(Some(&b.to_string_lossy()))], Some(0)),
            ],
        );
        match plan_restore(&base, Some(&file), &index) {
            RestorePlan::Prompt(file, crash) => {
                // 两个窗口的快照进入同一个恢复对话框列表。
                assert_eq!(crash.len(), 2);
                assert_eq!(file.windows.len(), 2);
            }
            other => panic!("expected Prompt, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&ws);
    }
}
