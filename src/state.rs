//! 应用级共享状态（多窗口之间复用的一份）：设置、崩溃快照索引、窗口注册表、
//! 未命名文档计数、pandoc 探测缓存与退出流程队列。
//!
//! 每个 `Workbench`（窗口）只持有窗口内的状态；这里保存的都是在任意窗口修改后
//! 对全部窗口生效的数据。`AppState` 是 gpui `Global`，通过 `cx.global(_mut)`
//! 访问；窗口注册表在每次遍历时按 `cx.windows()` 修剪已关闭的窗口。

use std::collections::VecDeque;

use gpui_kit::*;

use crate::bgtest;
use crate::pandoc::PandocInfo;
use crate::session::{SnapshotIndex, WindowSession};
use crate::settings::Settings;

use crate::app::Workbench;

pub(crate) use crate::menus::WINDOW_LIST_LIMIT;
/// 新建窗口的级联偏移（相对当前窗口向右下错开）。
pub(crate) const CASCADE_OFFSET: f32 = 24.0;

/// 退出流程的一个待处理步骤：某个窗口里的某个未保存文档。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QuitStep {
    pub window: AnyWindowHandle,
    pub doc: u64,
}

/// 注册表里的一条窗口记录：句柄（用于窗口级操作：激活、矩形、标题）
/// 与根视图实体（gpui-kit 的 open_window 会把视图包进 base::Root，
/// 窗口根的 downcast 拿不到 Workbench，所以实体要在构造时登记）。
#[derive(Clone)]
pub(crate) struct WindowEntry {
    pub handle: AnyWindowHandle,
    pub entity: Entity<Workbench>,
    /// 是否已在 `cx.windows()` 里出现过（构造期间登记的窗口要等 open_window
    /// 完成才进入应用窗口表；在那之前不能按「不在表里」误删）。
    live: bool,
}

/// 应用级共享状态。
pub(crate) struct AppState {
    /// 全局设置（主题、最近文件、自定义导出、restore_session、image_folder 等）。
    pub settings: Settings,
    /// 崩溃快照索引（内存态权威；index.json 由主线程整体重写）。
    pub snapshot_index: SnapshotIndex,
    /// 已打开窗口（创建顺序；关闭的窗口在遍历时修剪）。
    pub windows: Vec<WindowEntry>,
    /// 未命名文档计数（跨窗口唯一，避免两个窗口出现同名「未命名-1」）。
    pub untitled_counter: u32,
    /// pandoc 探测结果（None = 未装或未检测完；「重新检测」后刷新）。
    pub pandoc_info: Option<PandocInfo>,
    /// pandoc 是否已经探测过。
    pub pandoc_checked: bool,
    /// 全局快照定时器是否已排程（全部窗口共用一个）。
    pub snapshot_scheduled: bool,
    /// ⌘Q 退出流程：剩余待处理的未保存文档（跨窗口）。
    pub quit_queue: VecDeque<QuitStep>,
}

impl Global for AppState {}

impl AppState {
    pub(crate) fn new(settings: Settings) -> Self {
        Self {
            settings,
            snapshot_index: SnapshotIndex::default(),
            windows: Vec::new(),
            untitled_counter: 0,
            pandoc_info: None,
            pandoc_checked: false,
            snapshot_scheduled: false,
            quit_queue: VecDeque::new(),
        }
    }

    /// 分配下一个未命名文档编号。
    pub(crate) fn next_untitled(&mut self) -> u32 {
        self.untitled_counter += 1;
        self.untitled_counter
    }

    /// 恢复 / 转未命名时出现过一个编号：把全局计数推到至少该值（编号不回退、不复用）。
    pub(crate) fn observe_untitled(&mut self, number: u32) {
        if number > self.untitled_counter {
            self.untitled_counter = number;
        }
    }
}

// ---- 窗口注册表 ----

/// 登记一个新窗口（Workbench 构造时调用）。
pub(crate) fn register_window(handle: AnyWindowHandle, entity: Entity<Workbench>, cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    log::debug!(
        "register_window {} (total {})",
        handle.window_id().as_u64(),
        state.windows.len() + 1
    );
    if !state.windows.iter().any(|existing| existing.handle == handle) {
        state.windows.push(WindowEntry {
            handle,
            entity,
            live: false,
        });
    }
}

/// 存活窗口（按创建顺序）：已在应用窗口表里的记为「已激活」；已激活但不在表里的
/// 是关闭了的窗口，修剪掉。构造期间刚登记、还没进表的窗口保留（登记后由
/// open_window 收尾放进表里）。
pub(crate) fn live_windows(cx: &mut App) -> Vec<WindowEntry> {
    let open: Vec<AnyWindowHandle> = cx.windows().into_iter().collect();
    let state = cx.global_mut::<AppState>();
    state
        .windows
        .retain_mut(|window| {
            if open.contains(&window.handle) {
                window.live = true;
                true
            } else {
                // 还没进过应用窗口表的是「正在打开」的窗口：保留
                // （open_window 收尾时会把它放进表里；打开失败的条目
                // 会在 update_workbench 里安全失败，不碍事）。
                !window.live
            }
        });
    state.windows.clone()
}

/// 焦点循环目标：注册表里当前窗口的下一个（只有一个窗口时返回 None）。
pub(crate) fn next_window_after(current: AnyWindowHandle, cx: &mut App) -> Option<WindowEntry> {
    let windows = live_windows(cx);
    if windows.len() < 2 {
        return None;
    }
    let index = windows
        .iter()
        .position(|entry| entry.handle == current)
        .unwrap_or(0);
    let next = (index + 1) % windows.len();
    windows.get(next).cloned()
}

/// 按 `WindowId` 查找存活的窗口记录。
pub(crate) fn find_window(cx: &mut App, id: WindowId) -> Option<WindowEntry> {
    live_windows(cx).into_iter().find(|window| window.handle.window_id() == id)
}

/// 更新某个窗口的 Workbench（窗口已关闭时返回 None）。
pub(crate) fn update_workbench<R>(
    handle: AnyWindowHandle,
    cx: &mut App,
    f: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> R,
) -> Option<R> {
    let Some(entry) = live_windows(cx).into_iter().find(|w| w.handle == handle) else {
        log::debug!("update_workbench: window {} not registered", handle.window_id().as_u64());
        return None;
    };
    let result = handle.update(cx, |_root, window, cx| {
        entry.entity.update(cx, |this, cx| f(this, window, cx))
    });
    if let Err(err) = &result {
        log::debug!("update_workbench: window {} update failed: {err}", handle.window_id().as_u64());
    }
    result.ok()
}

// ---- 窗口矩形 ----

/// 主屏幕范围（拿不到显示信息时返回 None，调用方保持原值）。
pub(crate) fn main_screen_bounds(cx: &App) -> Option<Bounds<Pixels>> {
    cx.primary_display().map(|display| display.bounds())
}

/// 把窗口矩形拉回屏幕范围内：完全包含在 `screen` 里；窗口比屏幕大时贴屏幕原点并
/// 收缩到屏幕尺寸（保留「看得见」这一目标，尺寸让位于屏幕）。
pub(crate) fn clamp_to_screen(bounds: Bounds<Pixels>, screen: Bounds<Pixels>) -> Bounds<Pixels> {
    let width = bounds.size.width.min(screen.size.width);
    let height = bounds.size.height.min(screen.size.height);
    let max_x = screen.origin.x + screen.size.width - width;
    let max_y = screen.origin.y + screen.size.height - height;
    let x = bounds.origin.x.clamp(screen.origin.x, max_x);
    let y = bounds.origin.y.clamp(screen.origin.y, max_y);
    Bounds::new(point(x, y), size(width, height))
}

/// 级联位置：在 `bounds` 基础上向右下错开 `CASCADE_OFFSET`。
pub(crate) fn cascaded_bounds(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(
            bounds.origin.x + px(CASCADE_OFFSET),
            bounds.origin.y + px(CASCADE_OFFSET),
        ),
        bounds.size,
    )
}

// ---- 每窗口数据的读取（供会话 / 菜单汇总） ----

/// 一个窗口的菜单标题与焦点态（供「窗口」菜单数据；窗口已关闭时跳过）。
/// 返回 `(window_id, 显示文本, 是否焦点窗口)`。
pub(crate) fn read_window_menu_entry(
    handle: AnyWindowHandle,
    cx: &mut App,
) -> Option<(u64, String, bool)> {
    update_workbench(handle, cx, |this, window, _cx| {
        (
            handle.window_id().as_u64(),
            crate::menus::window_menu_label(
                this.workspace.active_doc().map(|doc| doc.title()).as_deref(),
                this.workspace
                    .root
                    .as_deref()
                    .and_then(|root| root.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .as_deref(),
            ),
            window.is_window_active(),
        )
    })
}

/// 一个窗口的未保存文档 id 列表（窗口已关闭时返回 None）。
pub(crate) fn window_dirty_doc_ids(handle: AnyWindowHandle, cx: &mut App) -> Option<Vec<u64>> {
    update_workbench(handle, cx, |this, _window, _cx| {
        this.workspace
            .docs
            .iter()
            .filter(|doc| doc.dirty)
            .map(|doc| doc.id)
            .collect::<Vec<u64>>()
    })
}

/// 读取一个窗口的会话片段（窗口已关闭时返回 None）。
/// 返回 `(窗口是否在恢复中, 会话片段)`。
pub(crate) fn read_window_session(
    handle: AnyWindowHandle,
    cx: &mut App,
) -> Option<(bool, WindowSession)> {
    update_workbench(handle, cx, |this, window, cx| {
        (
            this.restoring,
            WindowSession {
                // 后台测试模式：窗口位置不写入会话（屏幕外坐标不落盘）。
                bounds: bgtest::session_window_rect(window.window_bounds()),
                docs: this.session_docs(cx),
                active: this.session_active_index(),
                sidebar_visible: this.workspace.sidebar_visible,
                sidebar_panel: Some(this.session_panel_name().to_string()),
            },
        )
    })
}

// ---- 会话写入（应用级） ----

/// 写入全部窗口的会话。`exclude` 的窗口不参与（正在关闭自己）；
/// 任一窗口还在恢复会话时跳过本次写入（恢复完成后再写）。
/// 通过 `App::defer` 调用，避免在某个窗口的更新栈里重入该窗口。
pub(crate) fn write_session_all(cx: &mut App, exclude: Option<AnyWindowHandle>, clean: bool) {
    let Some(base) = crate::settings::data_dir() else {
        return;
    };
    let mut windows: Vec<WindowSession> = Vec::new();
    for entry in live_windows(cx) {
        if exclude == Some(entry.handle) {
            continue;
        }
        let Some((restoring, piece)) = read_window_session(entry.handle, cx) else {
            continue;
        };
        if restoring {
            log::debug!(
                "skip session write: window {} restoring",
                entry.handle.window_id().as_u64()
            );
            return;
        }
        windows.push(piece);
    }
    let file = crate::session::SessionFileV2 {
        version: crate::session::SESSION_VERSION,
        clean,
        saved_at: crate::session::now_ms(),
        windows,
    };
    crate::session::write_session(&base, &file);
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size, Bounds, Pixels};

    use super::{clamp_to_screen, cascaded_bounds};

    fn screen() -> Bounds<Pixels> {
        Bounds::new(point(px(0.0), px(0.0)), size(px(1440.0), px(900.0)))
    }

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn cascaded_bounds_shifts_down_right() {
        let next = cascaded_bounds(bounds(100.0, 200.0, 800.0, 600.0));
        assert_eq!(next.origin, point(px(124.0), px(224.0)));
        assert_eq!(next.size, size(px(800.0), px(600.0)));
    }

    #[test]
    fn clamp_keeps_fully_visible_window_untouched() {
        let window = bounds(100.0, 100.0, 800.0, 600.0);
        assert_eq!(clamp_to_screen(window, screen()), window);
    }

    #[test]
    fn clamp_pulls_offscreen_window_back() {
        // 完全在屏幕右侧之外：拉回到右边缘贴齐。
        let clamped = clamp_to_screen(bounds(2000.0, 100.0, 800.0, 600.0), screen());
        assert_eq!(clamped.origin, point(px(640.0), px(100.0)));
        assert_eq!(clamped.size, size(px(800.0), px(600.0)));
        // 完全在屏幕下方之外：拉回到下边缘贴齐。
        let clamped = clamp_to_screen(bounds(100.0, 2000.0, 800.0, 600.0), screen());
        assert_eq!(clamped.origin, point(px(100.0), px(300.0)));
        // 负坐标（屏幕左上之外）：拉回原点。
        let clamped = clamp_to_screen(bounds(-500.0, -500.0, 800.0, 600.0), screen());
        assert_eq!(clamped.origin, point(px(0.0), px(0.0)));
    }

    #[test]
    fn clamp_shrinks_oversized_window_to_screen() {
        let clamped = clamp_to_screen(bounds(0.0, 0.0, 4000.0, 3000.0), screen());
        assert_eq!(clamped.origin, point(px(0.0), px(0.0)));
        assert_eq!(clamped.size, size(px(1440.0), px(900.0)));
        // 部分越界且窗口大于屏幕：贴屏幕原点并取屏幕尺寸。
        let clamped = clamp_to_screen(bounds(500.0, 500.0, 4000.0, 3000.0), screen());
        assert_eq!(clamped.origin, point(px(0.0), px(0.0)));
        assert_eq!(clamped.size, size(px(1440.0), px(900.0)));
    }

    #[test]
    fn clamp_keeps_size_when_window_fits() {
        // 级联后越界的窗口：位置拉回、尺寸不变。
        let cascaded = cascaded_bounds(bounds(1400.0, 880.0, 800.0, 600.0));
        let clamped = clamp_to_screen(cascaded, screen());
        assert_eq!(clamped.size, size(px(800.0), px(600.0)));
        assert!(clamped.origin.x.as_f32() + clamped.size.width.as_f32() <= 1440.0);
        assert!(clamped.origin.y.as_f32() + clamped.size.height.as_f32() <= 900.0);
    }
}
