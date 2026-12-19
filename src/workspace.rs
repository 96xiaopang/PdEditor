//! 工作区数据：根目录、已打开文档、活动标签与资源管理器状态。
//!
//! 文件系统读写不在这里做（由 `Workbench` 放到后台执行器），本模块只保存内存状态。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::base::VirtualListScrollHandle;
use gpui_kit::component::input::InputState;
use gpui_kit::*;

use crate::document::OpenDoc;
use crate::shell::{SIDEBAR_DEFAULT_WIDTH, TREE_ROW_HEIGHT};

/// 侧边栏当前面板：文件树 / 大纲 / 搜索。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SidePanel {
    #[default]
    #[serde(rename = "files")]
    Files,
    #[serde(rename = "outline")]
    Outline,
    #[serde(rename = "search")]
    Search,
}

#[derive(Clone, Debug)]
pub struct FsEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug)]
pub struct ExplorerRow {
    pub depth: usize,
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub expanded: bool,
    pub is_root: bool,
    /// 新建条目时插入的临时行，名称位置渲染行内输入框。
    pub is_new: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineEditKind {
    Rename,
    NewFile,
    NewFolder,
}

/// 资源管理器里的行内命名状态（重命名 / 新建）。
pub struct InlineEdit {
    /// 每次编辑递增，异步操作回来时用来判断是否仍是同一次编辑。
    pub id: u64,
    pub kind: InlineEditKind,
    pub input: Entity<InputState>,
    /// 重命名：原路径；新建：目标目录。
    pub path: PathBuf,
    /// 订阅输入事件；替换或取消编辑时随之释放。
    pub _subs: Vec<Subscription>,
}

pub struct Explorer {
    pub root: Option<PathBuf>,
    pub root_expanded: bool,
    /// 已加载目录的子项缓存（懒加载）。
    pub entries: HashMap<PathBuf, Vec<FsEntry>>,
    pub expanded: HashSet<PathBuf>,
    pub loading: HashSet<PathBuf>,
    pub selected: Option<PathBuf>,
    /// 扁平化的可见行。
    pub rows: Vec<ExplorerRow>,
    /// 与 `rows` 一一对应的行尺寸，供虚拟列表使用。
    pub sizes: Rc<Vec<Size<Pixels>>>,
    pub scroll: VirtualListScrollHandle,
    /// 行内重命名 / 新建的状态。
    pub editing: Option<InlineEdit>,
}

impl Default for Explorer {
    fn default() -> Self {
        Self {
            root: None,
            root_expanded: true,
            entries: HashMap::new(),
            expanded: HashSet::new(),
            loading: HashSet::new(),
            selected: None,
            rows: Vec::new(),
            sizes: Rc::new(Vec::new()),
            scroll: VirtualListScrollHandle::new(),
            editing: None,
        }
    }
}

impl Explorer {
    pub fn clear(&mut self) {
        self.root = None;
        self.root_expanded = true;
        self.entries.clear();
        self.expanded.clear();
        self.loading.clear();
        self.selected = None;
        self.editing = None;
        self.rows.clear();
        self.sizes = Rc::new(Vec::new());
    }

    pub fn set_root(&mut self, root: PathBuf) {
        self.clear();
        self.root = Some(root);
        self.root_expanded = true;
        self.rebuild_rows();
    }

    pub fn rebuild_rows(&mut self) {
        self.rows.clear();
        let Some(root) = self.root.clone() else {
            self.sizes = Rc::new(Vec::new());
            return;
        };
        let root_name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().into_owned());
        self.rows.push(ExplorerRow {
            depth: 0,
            path: root.clone(),
            name: root_name,
            is_dir: true,
            expanded: self.root_expanded,
            is_root: true,
            is_new: false,
        });
        if self.root_expanded {
            Self::push_children(&mut self.rows, &self.entries, &self.expanded, &root, 1);
        }
        // 新建时在目标目录的子树末尾插入一条临时行。
        let pending_new = match &self.editing {
            Some(edit) if matches!(edit.kind, InlineEditKind::NewFile | InlineEditKind::NewFolder) => {
                Some((edit.path.clone(), edit.kind == InlineEditKind::NewFolder))
            }
            _ => None,
        };
        if let Some((parent, is_dir)) = pending_new {
            let (insert_at, depth) = match self.rows.iter().position(|row| row.path == parent) {
                Some(ix) => {
                    let depth = self.rows[ix].depth;
                    let mut at = ix + 1;
                    while at < self.rows.len() && self.rows[at].depth > depth {
                        at += 1;
                    }
                    (at, depth + 1)
                }
                None => (self.rows.len(), 1),
            };
            self.rows.insert(
                insert_at,
                ExplorerRow {
                    depth,
                    path: parent.join("\u{0}new"),
                    name: String::new(),
                    is_dir,
                    expanded: false,
                    is_root: false,
                    is_new: true,
                },
            );
        }
        self.sizes = Rc::new(vec![
            size(px(SIDEBAR_DEFAULT_WIDTH), px(TREE_ROW_HEIGHT));
            self.rows.len()
        ]);
    }

    fn push_children(
        rows: &mut Vec<ExplorerRow>,
        entries: &HashMap<PathBuf, Vec<FsEntry>>,
        expanded: &HashSet<PathBuf>,
        dir: &Path,
        depth: usize,
    ) {
        let Some(children) = entries.get(dir) else {
            return;
        };
        for entry in children {
            let is_expanded = entry.is_dir && expanded.contains(&entry.path);
            rows.push(ExplorerRow {
                depth,
                path: entry.path.clone(),
                name: entry.name.clone(),
                is_dir: entry.is_dir,
                expanded: is_expanded,
                is_root: false,
                is_new: false,
            });
            if is_expanded {
                Self::push_children(rows, entries, expanded, &entry.path, depth + 1);
            }
        }
    }

    /// 新建文件/文件夹的目标目录：选中目录本身，选中文件的父目录，否则根目录。
    pub fn target_directory(&self) -> Option<PathBuf> {
        let root = self.root.clone()?;
        match &self.selected {
            Some(selected) if selected.is_dir() => Some(selected.clone()),
            Some(selected) => Some(
                selected
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| root.clone()),
            ),
            None => Some(root),
        }
    }
}

pub struct Workspace {
    pub root: Option<PathBuf>,
    pub docs: Vec<OpenDoc>,
    pub active: Option<u64>,
    pub next_doc_id: u64,
    pub explorer: Explorer,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub sidebar_panel: SidePanel,
}

impl Workspace {
    pub fn new(sidebar_width: f32, sidebar_visible: bool, sidebar_panel: SidePanel) -> Self {
        Self {
            root: None,
            docs: Vec::new(),
            active: None,
            next_doc_id: 1,
            explorer: Explorer::default(),
            sidebar_visible,
            sidebar_width,
            sidebar_panel,
        }
    }

    pub fn alloc_doc_id(&mut self) -> u64 {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        id
    }

    pub fn doc(&self, id: u64) -> Option<&OpenDoc> {
        self.docs.iter().find(|doc| doc.id == id)
    }

    pub fn doc_mut(&mut self, id: u64) -> Option<&mut OpenDoc> {
        self.docs.iter_mut().find(|doc| doc.id == id)
    }

    pub fn active_doc(&self) -> Option<&OpenDoc> {
        self.active.and_then(|id| self.doc(id))
    }

    pub fn active_index(&self) -> Option<usize> {
        let active = self.active?;
        self.docs.iter().position(|doc| doc.id == active)
    }

    pub fn doc_id_for_path(&self, path: &Path) -> Option<u64> {
        self.docs
            .iter()
            .find(|doc| doc.path.as_deref() == Some(path))
            .map(|doc| doc.id)
    }

    pub fn has_dirty_docs(&self) -> bool {
        self.docs.iter().any(|doc| doc.dirty)
    }
}

/// 目录子项排序：文件夹在前、文件在后，各自不区分大小写（同音时按原名）。
pub fn sort_entries(entries: &mut [FsEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// 把目录子项读出并排序；隐藏项跳过。
pub fn read_dir_sorted(path: &Path) -> std::io::Result<Vec<FsEntry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let file_type = entry.file_type()?;
        let is_dir = if file_type.is_symlink() {
            entry.metadata().map(|meta| meta.is_dir()).unwrap_or(false)
        } else {
            file_type.is_dir()
        };
        entries.push(FsEntry {
            path: entry.path(),
            name,
            is_dir,
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

/// 规范化路径，用于标签去重；失败时原样返回。
pub fn normalize_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}
