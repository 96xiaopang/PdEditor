//! 图片落盘目录设置：`image_folder` 支持变量替换与回退规则（纯函数，可单测）。
//!
//! - 未设置时沿用现状：文档目录下的 `assets/`。
//! - 支持 `${filename}`（文档主文件名）与 `${date}`（YYYYMMDD）。
//! - 路径相对于文档所在目录；未命名文档或目录无法创建时退回现有行为。

use std::path::{Path, PathBuf};

/// 解析图片目录。返回 `None` 表示回退到现有行为（调用方自行落到 base_dir/assets）。
///
/// - `setting`：settings.json 里的 `image_folder`（空串按未设置处理）。
/// - `doc_stem`：文档主文件名（不含扩展名）；未命名文档为 `None`。
/// - `doc_dir`：文档所在目录；未命名文档为 `None`。
pub fn resolve_image_dir(
    setting: Option<&str>,
    doc_stem: Option<&str>,
    doc_dir: Option<&Path>,
) -> Option<PathBuf> {
    let dir = doc_dir?;
    // 未设置或空串：沿用现状 `assets/`。
    let template = match setting.map(str::trim).filter(|text| !text.is_empty()) {
        Some(template) => template,
        None => return Some(dir.join("assets")),
    };
    // ${filename} 需要文档主文件名；未命名文档没有，退回现有行为。
    if template.contains("${filename}") && doc_stem.is_none() {
        return None;
    }
    let expanded = expand_template(template, doc_stem.unwrap_or(""), &today());
    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        Some(path)
    } else {
        Some(dir.join(path))
    }
}

/// `${filename}` 与 `${date}` 替换；未知变量原样保留。
pub fn expand_template(template: &str, filename: &str, date: &str) -> String {
    template
        .replace("${filename}", filename)
        .replace("${date}", date)
}

/// 偏好设置面板里 `image_folder` 输入的校验：与 `resolve_image_dir` 的相对路径语义一致——
/// 必须是相对文档目录的路径，不允许绝对路径（含 `~` 开头），不允许 `..` 逃出文档目录。
/// 留空视为未设置（回退 `assets/`），返回 `Ok(())`。
pub fn validate_folder_setting(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with('/') {
        return Err("不能使用绝对路径，请使用相对文档目录的路径".to_string());
    }
    if trimmed.starts_with('~') {
        return Err("不支持主目录（~）开头，请使用相对文档目录的路径".to_string());
    }
    let escapes = Path::new(trimmed)
        .components()
        .any(|component| component == std::path::Component::ParentDir);
    if escapes {
        return Err("不能包含 ..（图片目录不能写到文档目录之外）".to_string());
    }
    Ok(())
}

/// 用示例文档「笔记.md」展开模板得到预览目录（空设置回退 `assets`；展示时去掉开头的 `./`）。
pub fn preview_for_doc(setting: &str) -> String {
    let template = setting.trim();
    if template.is_empty() {
        return "assets".to_string();
    }
    let expanded = expand_template(template, "笔记", &today());
    expanded
        .strip_prefix("./")
        .unwrap_or(&expanded)
        .to_string()
}

/// YYYYMMDD。
pub fn today() -> String {
    // date 命令在所有目标平台可用；失败时退回 epoch 天数换算的近似值（仅影响目录名）。
    std::process::Command::new("date")
        .arg("+%Y%m%d")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit()))
        .unwrap_or_else(|| {
            let days = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs() / 86400)
                .unwrap_or(0);
            format!("{days}")
        })
}

/// 目标目录相对文档目录的展示路径（Markdown 里写的相对路径，正斜杠分隔）。
/// 不在文档目录下（绝对路径自定义）时返回绝对路径字符串。
pub fn relative_display_path(doc_dir: &Path, target: &Path) -> String {
    let ok = target
        .strip_prefix(doc_dir)
        .ok()
        .map(|rel| rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"));
    ok.unwrap_or_else(|| target.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_setting_uses_assets() {
        let dir = Path::new("/tmp/ws");
        assert_eq!(
            resolve_image_dir(None, Some("notes"), Some(dir)),
            Some(PathBuf::from("/tmp/ws/assets"))
        );
        assert_eq!(
            resolve_image_dir(Some(""), Some("notes"), Some(dir)),
            Some(PathBuf::from("/tmp/ws/assets"))
        );
        assert_eq!(
            resolve_image_dir(Some("  "), Some("notes"), Some(dir)),
            Some(PathBuf::from("/tmp/ws/assets"))
        );
    }

    #[test]
    fn variables_are_expanded() {
        let dir = Path::new("/tmp/ws");
        assert_eq!(
            resolve_image_dir(Some("./${filename}.assets"), Some("notes"), Some(dir)),
            Some(PathBuf::from("/tmp/ws/notes.assets"))
        );
        assert_eq!(
            resolve_image_dir(Some("images/${date}"), Some("notes"), Some(dir)),
            Some(PathBuf::from(format!("/tmp/ws/images/{}", today())))
        );
        assert_eq!(
            resolve_image_dir(
                Some("${date}/${filename}"),
                Some("报告"),
                Some(dir)
            ),
            Some(PathBuf::from(format!("/tmp/ws/{}/报告", today())))
        );
    }

    #[test]
    fn untitled_doc_falls_back_to_none() {
        // 未命名文档：${filename} 无法替换 → 回退现有行为。
        assert_eq!(resolve_image_dir(Some("./${filename}.assets"), None, None), None);
        // 不含变量的设置在无目录时同样回退。
        assert_eq!(resolve_image_dir(Some("images"), Some("notes"), None), None);
    }

    #[test]
    fn unknown_variables_are_kept_verbatim() {
        assert_eq!(expand_template("${foo}/${date}", "a", "20261219"), "${foo}/20261219");
    }

    #[test]
    fn relative_display_path_uses_forward_slashes() {
        let doc_dir = Path::new("/tmp/ws");
        let target = PathBuf::from("/tmp/ws/notes.assets").join("pic.png");
        assert_eq!(relative_display_path(doc_dir, &target), "notes.assets/pic.png");
        let legacy = PathBuf::from("/tmp/ws/assets/pic.png");
        assert_eq!(relative_display_path(doc_dir, &legacy), "assets/pic.png");
        // 目录之外：返回原样字符串。
        assert_eq!(
            relative_display_path(doc_dir, &PathBuf::from("/other/pic.png")),
            "/other/pic.png"
        );
    }

    #[test]
    fn folder_setting_validation_rejects_absolute_and_escape() {
        // 留空 / 空白：未设置，合法。
        assert_eq!(validate_folder_setting(""), Ok(()));
        assert_eq!(validate_folder_setting("   "), Ok(()));
        // 合法相对路径。
        assert_eq!(validate_folder_setting("./${filename}.assets"), Ok(()));
        assert_eq!(validate_folder_setting("images/${date}"), Ok(()));
        assert_eq!(validate_folder_setting("assets"), Ok(()));
        // 绝对路径。
        assert!(validate_folder_setting("/abs/path").is_err());
        // 主目录开头。
        assert!(validate_folder_setting("~/Pictures").is_err());
        // .. 逃出文档目录。
        assert!(validate_folder_setting("../x").is_err());
        assert!(validate_folder_setting("a/../../x").is_err());
        // 中间的 ..（按组件逐字检查，不做路径归一）：一律拒绝。
        assert!(validate_folder_setting("./a/../b").is_err());
    }

    #[test]
    fn preview_expands_sample_doc_name() {
        assert_eq!(preview_for_doc(""), "assets");
        assert_eq!(preview_for_doc("   "), "assets");
        assert_eq!(preview_for_doc("./${filename}.assets"), "笔记.assets");
        assert_eq!(
            preview_for_doc("images/${date}"),
            format!("images/{}", today())
        );
    }
}
