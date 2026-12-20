//! 自动保存的纯判定逻辑（可单测）：延迟触发、是否应当保存、外部修改冲突与
//! 不可写检测。落盘本身复用现有保存流程（`Workbench::write_doc`，后台线程写）。
//!
//! 规则：
//! - 只对有路径的文档自动保存；未命名文档不保存，也绝不弹另存为对话框；
//! - 只在文档确实有未保存修改（dirty）时保存；
//! - 文件在磁盘上被外部改过（当前磁盘内容 ≠ 上次加载/保存内容）时跳过，
//!   保持未保存状态，等用户手动保存按现有流程处理；
//! - 只读 / 已被删除 / 无权限：跳过，不弹错误。

use std::time::{Duration, Instant};

/// 延迟触发判定：距离最后一次修改是否已超过延迟时长。
#[inline]
pub fn delay_elapsed(last_edit: Instant, delay: Duration, now: Instant) -> bool {
    now.duration_since(last_edit) >= delay
}

/// 是否应当自动保存：有路径、有未保存修改、无外部修改冲突、文件可写。
#[inline]
pub fn should_save(has_path: bool, dirty: bool, conflict: bool, unwritable: bool) -> bool {
    has_path && dirty && !conflict && !unwritable
}

/// 外部修改冲突：磁盘当前内容与文档的保存态内容（归一化后）不一致即视为冲突。
/// 判定口径与既有「外部修改」处理一致（`reload_externally_changed_docs` 里
/// `loaded.text != saved_text` 只提示、不覆盖）。
#[inline]
pub fn disk_conflicts(saved_text: &str, disk_text: &str) -> bool {
    disk_text != saved_text
}

/// 不可写检测：文件不存在 / 是目录 / 只读权限时跳过自动保存（不弹错误对话框）。
pub fn unwritable(meta: Option<&std::fs::Metadata>) -> bool {
    match meta {
        None => true,
        Some(meta) => meta.is_dir() || meta.permissions().readonly(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{delay_elapsed, disk_conflicts, should_save, unwritable};

    #[test]
    fn delay_elapsed_requires_full_delay_since_last_edit() {
        let start = Instant::now();
        let last_edit = start + Duration::from_millis(1_000);
        let delay = Duration::from_millis(2_000);
        // 修改后 1 秒：未到延迟。
        assert!(!delay_elapsed(last_edit, delay, start + Duration::from_millis(2_500)));
        // 修改后 3 秒：已到延迟（继续输入会推迟 last_edit，从而推迟触发）。
        assert!(delay_elapsed(last_edit, delay, start + Duration::from_millis(4_000)));
        // 恰好等于延迟：触发。
        assert!(delay_elapsed(last_edit, delay, start + Duration::from_millis(3_000)));
    }

    #[test]
    fn should_save_rules() {
        // 正常：有路径 + 有修改 + 无冲突 + 可写。
        assert!(should_save(true, true, false, false));
        // 未命名文档（无路径）不自动保存。
        assert!(!should_save(false, true, false, false));
        // 没有未保存修改时不保存。
        assert!(!should_save(true, false, false, false));
        // 外部修改冲突：跳过。
        assert!(!should_save(true, true, true, false));
        // 只读 / 已删除：跳过。
        assert!(!should_save(true, true, false, true));
    }

    #[test]
    fn disk_conflicts_matches_existing_external_change_semantics() {
        // 磁盘与保存态一致（自己保存的回环）：不冲突。
        assert!(!disk_conflicts("# 标题\n", "# 标题\n"));
        // 外部程序改写了磁盘：冲突（跳过自动保存，不静默覆盖）。
        assert!(disk_conflicts("# 标题\n", "# 标题\n\n外部追加\n"));
        // 空内容 vs 有内容：冲突。
        assert!(disk_conflicts("", "x"));
    }

    #[test]
    fn unwritable_covers_missing_dir_and_readonly() {
        // 不存在（None）：不可写。
        assert!(unwritable(None));
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-autosave-test-{}-dir",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // 目录：不可写。
        assert!(unwritable(std::fs::metadata(&dir).ok().as_ref()));
        let file = dir.join("note.md");
        std::fs::write(&file, "hi").unwrap();
        // 普通文件：可写。
        assert!(!unwritable(std::fs::metadata(&file).ok().as_ref()));
        // 只读文件：不可写。
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            perms.set_mode(perms.mode() & 0o555);
        }
        #[cfg(not(unix))]
        {
            perms.set_readonly(true);
        }
        std::fs::set_permissions(&file, perms).unwrap();
        assert!(unwritable(std::fs::metadata(&file).ok().as_ref()));
        // 清理：恢复可写再删（只读文件在部分平台删不掉）。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
