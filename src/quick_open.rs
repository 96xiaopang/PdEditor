//! 快速打开：工作区文本文件索引与简单子序列模糊匹配（纯逻辑，可单测）。

use std::path::{Path, PathBuf};

/// 索引条目上限，避免超大仓库拖慢后台扫描。
pub const MAX_ENTRIES: usize = 20_000;
/// 浮层最多显示的结果数。
pub const MAX_RESULTS: usize = 50;

const EXCLUDED_DIRS: &[&str] = &["target", "node_modules", ".git"];

const TEXT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "mdx", "txt", "text", "log", "rst", "json", "jsonc", "toml", "yaml", "yml",
    "rs", "py", "pyi", "js", "mjs", "cjs", "jsx", "ts", "tsx", "html", "htm", "css", "scss",
    "csv", "xml", "svg", "sh", "bash", "zsh", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "go",
    "java", "kt", "kts", "swift", "rb", "php", "sql", "diff", "patch", "lua", "zig", "ini",
    "cfg", "conf", "dart", "scala", "ex", "exs", "proto", "mk",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenEntry {
    pub path: PathBuf,
    /// 文件名（含扩展名）。
    pub name: String,
    /// 相对工作区根的路径（含文件名），用于结果行灰色路径与路径匹配。
    pub relative: String,
}

/// 文件扩展名是否属于可快速打开的文本类型。
pub fn is_indexable_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    TEXT_EXTENSIONS.contains(&ext.as_str())
}

/// 名称是否应跳过：隐藏项与约定的构建/依赖目录。
pub fn is_excluded_name(name: &str) -> bool {
    name.starts_with('.') || EXCLUDED_DIRS.contains(&name)
}

fn relative_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// 遍历工作区收集文本文件，跳过隐藏文件/目录与 target、node_modules、.git；上限 20000 条。
pub fn collect_index(root: &Path) -> Vec<QuickOpenEntry> {
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if entries.len() >= MAX_ENTRIES {
            break;
        }
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir.flatten() {
            if entries.len() >= MAX_ENTRIES {
                break;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if is_excluded_name(&name) {
                continue;
            }
            let path = item.path();
            let Ok(file_type) = item.file_type() else {
                continue;
            };
            // 不跟随符号链接，避免循环目录。
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() && is_indexable_file(&path) {
                entries.push(QuickOpenEntry {
                    relative: relative_string(root, &path),
                    name,
                    path,
                });
            }
        }
    }
    entries.sort_by(|a, b| {
        a.relative
            .to_lowercase()
            .cmp(&b.relative.to_lowercase())
            .then_with(|| a.relative.cmp(&b.relative))
    });
    entries
}

fn lower_chars(text: &str) -> Vec<char> {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn is_separator(ch: char) -> bool {
    matches!(ch, '/' | '\\' | '_' | '-' | '.' | ' ' | ':' | '(' | '[')
}

/// 简单子序列模糊匹配：按顺序命中全部查询字符，连续命中与单词开头额外加分。
/// 返回 `None` 表示无法匹配。
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let query = lower_chars(query);
    if query.is_empty() {
        return Some(0);
    }
    let candidate = lower_chars(candidate);
    if candidate.len() < query.len() {
        return None;
    }
    let mut score = 0i32;
    let mut qi = 0usize;
    let mut last_match: Option<usize> = None;
    for (ci, &ch) in candidate.iter().enumerate() {
        if qi >= query.len() {
            break;
        }
        if ch != query[qi] {
            continue;
        }
        score += 1;
        if last_match.is_some_and(|last| last + 1 == ci) {
            score += 8;
        }
        if ci == 0 || is_separator(candidate[ci - 1]) {
            score += 6;
        }
        last_match = Some(ci);
        qi += 1;
    }
    if qi == query.len() {
        Some(score)
    } else {
        None
    }
}

fn score_entry(query: &str, entry: &QuickOpenEntry) -> Option<i32> {
    let name_score = fuzzy_score(query, &entry.name);
    let path_score = fuzzy_score(query, &entry.relative);
    match (name_score, path_score) {
        // 文件名命中优先于只命中路径。
        (Some(name), _) => Some(name + 10_000),
        (None, Some(path)) => Some(path),
        (None, None) => None,
    }
}

/// 过滤并排序结果：空查询返回前 `limit` 个索引；否则按得分降序、路径字典序兜底。
pub fn filter_entries(entries: &[QuickOpenEntry], query: &str, limit: usize) -> Vec<usize> {
    let query = query.trim();
    if query.is_empty() {
        return (0..entries.len().min(limit)).collect();
    }
    let mut scored: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| score_entry(query, entry).map(|score| (score, index)))
        .collect();
    scored.sort_by(|(score_a, index_a), (score_b, index_b)| {
        score_b
            .cmp(score_a)
            .then_with(|| {
                entries[*index_a]
                    .relative
                    .to_lowercase()
                    .cmp(&entries[*index_b].relative.to_lowercase())
            })
            .then_with(|| index_a.cmp(index_b))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, index)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-quickopen-test-{}-{}-{n}",
            std::process::id(),
            tag
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(name: &str, relative: &str) -> QuickOpenEntry {
        QuickOpenEntry {
            path: PathBuf::from(format!("/tmp/ws/{relative}")),
            name: name.to_string(),
            relative: relative.to_string(),
        }
    }

    #[test]
    fn indexable_extensions_and_exclusions() {
        assert!(is_indexable_file(Path::new("notes.md")));
        assert!(is_indexable_file(Path::new("data.CSV")));
        assert!(is_indexable_file(Path::new("main.rs")));
        assert!(is_indexable_file(Path::new("index.html")));
        assert!(!is_indexable_file(Path::new("photo.png")));
        assert!(!is_indexable_file(Path::new("Makefile")));
        assert!(is_excluded_name(".git"));
        assert!(is_excluded_name(".hidden.md"));
        assert!(is_excluded_name("target"));
        assert!(is_excluded_name("node_modules"));
        assert!(!is_excluded_name("notes.md"));
    }

    #[test]
    fn collect_index_skips_hidden_and_excluded_dirs() {
        let root = temp_dir("collect");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join("notes.md"), "# notes").unwrap();
        std::fs::write(root.join("docs/guide.txt"), "guide").unwrap();
        std::fs::write(root.join("docs/pic.png"), "png").unwrap();
        std::fs::write(root.join("target/out.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("node_modules/pkg/index.js"), "x").unwrap();
        std::fs::write(root.join(".git/config"), "x").unwrap();
        std::fs::write(root.join(".hidden/secret.md"), "x").unwrap();
        std::fs::write(root.join(".dotfile.md"), "x").unwrap();

        let entries = collect_index(&root);
        let relatives: Vec<&str> = entries.iter().map(|e| e.relative.as_str()).collect();
        assert_eq!(relatives, vec!["docs/guide.txt", "notes.md"]);
        assert_eq!(entries[1].name, "notes.md");
        assert_eq!(entries[1].path, root.join("notes.md"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fuzzy_matching_subsequence_and_bonuses() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert!(fuzzy_score("xyz", "notes.md").is_none());
        assert!(fuzzy_score("nmd", "notes.md").is_some());
        // 连续命中比分散命中得分高。
        let consecutive = fuzzy_score("abc", "abc").unwrap();
        let scattered = fuzzy_score("abc", "axbxc").unwrap();
        assert!(consecutive > scattered, "{consecutive} <= {scattered}");
        // 单词开头比中间命中得分高。
        let word_start = fuzzy_score("bar", "foo_bar").unwrap();
        let mid_word = fuzzy_score("bar", "foobar").unwrap();
        assert!(word_start > mid_word, "{word_start} <= {mid_word}");
        // 大小写不敏感。
        assert!(fuzzy_score("README", "readme.md").is_some());
        assert!(fuzzy_score("readme", "README.md").is_some());
    }

    #[test]
    fn filter_prefers_filename_hits_and_limits_results() {
        let entries = vec![
            entry("notes.md", "docs/notes.md"),
            entry("main.rs", "notes/archive/main.rs"),
            entry("other.md", "notes/other.md"),
            entry("my-notes.md", "zzz/my-notes.md"),
            entry("readme.md", "README.md"),
        ];
        let results = filter_entries(&entries, "notes", MAX_RESULTS);
        // 文件名命中（notes.md / my-notes.md）优先于只在路径里命中的 main.rs / other.md。
        let filename_positions: Vec<usize> = results
            .iter()
            .position(|&i| i == 0)
            .into_iter()
            .chain(results.iter().position(|&i| i == 3))
            .collect();
        let path_positions: Vec<usize> = results
            .iter()
            .position(|&i| i == 1)
            .into_iter()
            .chain(results.iter().position(|&i| i == 2))
            .collect();
        assert_eq!(filename_positions.len(), 2);
        assert_eq!(path_positions.len(), 2);
        assert!(filename_positions.iter().max().unwrap() < path_positions.iter().min().unwrap());
        // 空查询按索引顺序取前 limit 个。
        assert_eq!(filter_entries(&entries, "", 2), vec![0, 1]);
        assert_eq!(filter_entries(&entries, "zzzz", 50), Vec::<usize>::new());
        let many: Vec<QuickOpenEntry> = (0..80)
            .map(|i| entry(&format!("file-{i}.md"), &format!("file-{i}.md")))
            .collect();
        assert_eq!(filter_entries(&many, "", MAX_RESULTS).len(), 50);
        assert_eq!(filter_entries(&many, "file", MAX_RESULTS).len(), 50);
    }
}
