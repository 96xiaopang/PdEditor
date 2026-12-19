//! macOS 导出 PDF 与打印：系统 WebKit 离屏渲染导出 HTML，再经 NSPrintOperation
//! 按 A4 分页落盘（导出）或弹出系统打印面板（⌘P 打印）。整条链路是主线程 API，分段驱动：
//! `start`（加载 HTML）→ 前台任务里反复 `poll`（每次间隔让出主线程事件循环）→ `finish`（落盘 / 打印）。
//!
//! 用旧版 WebKit1 `WebView`（进程内排版）而不是 `WKWebView`：WKWebView 的打印分页依赖
//! 进程外 WebContent 的异步排版回调，离屏（不挂在窗口上）时会无限产出空白页（已实测）；
//! WebKit1 在进程内同步排版，离屏打印收敛可靠。
//!
//! 非 macOS 平台本模块整体不编译，菜单项也不出现。

// 旧版 WebKit1 API 标记 deprecated（建议 WKWebView），但 WKWebView 离屏打印分页
// 不收敛（无限空白页，见上），这里有意使用旧 API。
#![allow(deprecated)]

use std::path::Path;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSPrintInfo, NSPrintJobDispositionValue, NSPrintJobSavingURL, NSPrintOperation,
    NSPrintSaveJob, NSPrintingPaginationMode,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSCopying, NSURL, NSString};
use objc2_web_kit::{WebFrame, WebView};

/// A4 纵向纸面尺寸（pt）。
pub const A4_WIDTH: f64 = 595.2;
pub const A4_HEIGHT: f64 = 841.8;
/// 页边距（pt）。
pub const MARGIN: f64 = 18.0;
/// 正文排版宽度 = 纸宽 − 左右边距（导出图片也用同一宽度）。
pub const CONTENT_WIDTH: f64 = A4_WIDTH - 2.0 * MARGIN;
/// 加载完成后认为排版稳定所需的静默时长（图片/字体加载完再留一小段时间）。
const SETTLE_DURATION: Duration = Duration::from_millis(700);
/// 等待加载的总超时（超时后按当前内容直接打印，避免永久卡住）。
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
/// 轮询间隔。
pub const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// 打印操作构造参数（纯数据，可单测）：纸张、边距、面板开关、页眉页脚。
/// WebKit1 的打印操作本身不生成页眉页脚，`prints_header_footer` 固定为 false，
/// 字段保留是为了把「不打印页眉页脚」作为显式契约写进配置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrintSpec {
    /// 纸张宽高（pt）。
    pub paper_width: f64,
    pub paper_height: f64,
    /// 四边页边距（pt）。
    pub margin: f64,
    /// 是否显示系统打印面板（⌘P 打印为 true，PDF 导出为 false）。
    pub shows_print_panel: bool,
    /// 是否显示打印进度面板。
    pub shows_progress_panel: bool,
    /// 是否打印页眉页脚（固定 false：WebKit1 打印操作不加页眉页脚）。
    pub prints_header_footer: bool,
}

impl PrintSpec {
    /// PDF 导出（调试钩子同路径）：A4、四边 18pt、不显示面板、直接落盘。
    pub fn silent_save() -> Self {
        Self {
            paper_width: A4_WIDTH,
            paper_height: A4_HEIGHT,
            margin: MARGIN,
            shows_print_panel: false,
            shows_progress_panel: false,
            prints_header_footer: false,
        }
    }

    /// ⌘P 打印：同一纸张与边距，显示系统打印面板与进度面板，
    /// 由用户选择打印机、份数、页面范围或存储为 PDF。
    pub fn interactive() -> Self {
        Self {
            shows_print_panel: true,
            shows_progress_panel: true,
            ..Self::silent_save()
        }
    }
}

/// 一次离屏渲染会话：「加载 HTML → 轮询等待排版稳定」的共用部分，
/// PDF 导出与导出图片 / 打印共用；完成后按各自方式收尾。
pub struct WebRenderSession {
    webview: Retained<WebView>,
    started_at: Instant,
    /// `isLoading` 变为 false 的时刻（排版稳定计时起点）。
    ready_since: Option<Instant>,
}

impl WebRenderSession {
    /// 创建离屏 WebView 并加载 HTML。必须在主线程调用。
    /// `base_dir` 作为 baseURL，让文档目录下的本地图片按相对路径加载。
    pub fn start(html: &str, base_dir: Option<&Path>) -> Result<Self, String> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err("渲染必须在主线程执行".to_string());
        };
        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(CONTENT_WIDTH, A4_HEIGHT));
        let webview = unsafe {
            WebView::initWithFrame_frameName_groupName(WebView::alloc(mtm), frame, None, None)
        }
        .ok_or_else(|| "无法创建 WebKit 视图".to_string())?;
        // 关掉原生滚动：正文按完整宽度排版（系统「始终显示滚动条」时滚动条会挤占
        // ~15pt，导出图片的正文宽度就不再是 CONTENT_WIDTH；打印分页走独立排版，不受影响）。
        if let Some(main_frame) = unsafe { webview.mainFrame() }
            && let Some(frame_view) = unsafe { main_frame.frameView(mtm) }
        {
            unsafe { frame_view.setAllowsScrolling(false) };
        }
        let main_frame: Retained<WebFrame> = unsafe { webview.mainFrame() }
            .ok_or_else(|| "无法获取 WebKit 主 frame".to_string())?;
        let base_url = base_dir
            .map(|dir| NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy())));
        let html_ns = NSString::from_str(html);
        unsafe { main_frame.loadHTMLString_baseURL(Some(&html_ns), base_url.as_deref()) };
        Ok(Self {
            webview,
            started_at: Instant::now(),
            ready_since: None,
        })
    }

    /// 轮询一次；返回 `true` 表示可以收尾（加载完成且排版稳定，或超时兜底）。
    pub fn poll(&mut self) -> bool {
        if unsafe { self.webview.isLoading() } {
            self.ready_since = None;
        } else {
            let since = *self.ready_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= SETTLE_DURATION {
                return true;
            }
        }
        self.started_at.elapsed() >= LOAD_TIMEOUT
    }

    /// 已渲染内容的 WebView（收尾阶段复用：打印 / 截图 / JS 测量）。
    pub fn webview(&self) -> &Retained<WebView> {
        &self.webview
    }

    /// 按 spec 构造打印信息（纸张、边距、分页模式；可选保存目标）。
    fn print_info(spec: &PrintSpec, out: Option<&Path>) -> Retained<NSPrintInfo> {
        let print_info = NSPrintInfo::init(NSPrintInfo::alloc());
        print_info.setPaperSize(CGSize::new(spec.paper_width, spec.paper_height));
        print_info.setTopMargin(spec.margin);
        print_info.setBottomMargin(spec.margin);
        print_info.setLeftMargin(spec.margin);
        print_info.setRightMargin(spec.margin);
        print_info.setHorizontallyCentered(false);
        print_info.setVerticallyCentered(false);
        print_info.setHorizontalPagination(NSPrintingPaginationMode::Automatic);
        print_info.setVerticalPagination(NSPrintingPaginationMode::Automatic);
        let dictionary = unsafe { print_info.dictionary() };
        if let Some(out) = out {
            // 任务 disposition：保存到文件（不显示打印面板）。
            let save_job: &NSPrintJobDispositionValue = unsafe { NSPrintSaveJob };
            print_info.setJobDisposition(save_job);
            let out_str = NSString::from_str(&out.to_string_lossy());
            let url = NSURL::fileURLWithPath(&out_str);
            let save_url: &NSString = unsafe { NSPrintJobSavingURL };
            let key = ProtocolObject::<dyn NSCopying>::from_ref(save_url);
            let value: Retained<AnyObject> = url.into_super().into_super();
            unsafe { dictionary.setObject_forKey(&value, key) };
        }
        print_info
    }

    /// 用当前渲染内容构造打印操作（PDF 落盘与 ⌘P 打印共用）。
    fn build_print_operation(
        &self,
        spec: &PrintSpec,
        out: Option<&Path>,
    ) -> Result<Retained<NSPrintOperation>, String> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err("打印必须在主线程执行".to_string());
        };
        let print_info = Self::print_info(spec, out);
        let main_frame = unsafe { self.webview.mainFrame() }
            .ok_or_else(|| "无法获取 WebKit 主 frame".to_string())?;
        let frame_view = unsafe { main_frame.frameView(mtm) }
            .ok_or_else(|| "无法获取 WebKit frame 视图".to_string())?;
        let operation = unsafe { frame_view.printOperationWithPrintInfo(Some(&print_info)) }
            .ok_or_else(|| "无法创建打印操作".to_string())?;
        operation.setShowsPrintPanel(spec.shows_print_panel);
        operation.setShowsProgressPanel(spec.shows_progress_panel);
        Ok(operation)
    }

    /// 导出 PDF：按 A4 分页静默写入 `out`（测试钩子与「导出 PDF…」共用）。
    /// 打印流水线内部自带嵌套事件循环，会短暂阻塞主线程（实测长文档 < 1s）。
    pub fn finish_pdf(self, out: &Path) -> Result<(), String> {
        let result = Self::run_pdf_save(&self, out);
        // WebView 在主线程释放。
        drop(self.webview);
        result
    }

    /// 静默保存版打印（不消耗会话）：导出 PDF 与导出图片的分页链路共用。
    pub fn run_pdf_save(session: &WebRenderSession, out: &Path) -> Result<(), String> {
        let operation = session.build_print_operation(&PrintSpec::silent_save(), Some(out))?;
        let ok = operation.runOperation();
        drop(operation);
        if !ok {
            return Err("打印操作未能完成".to_string());
        }
        if !out.exists() {
            return Err(format!("PDF 未生成：{}", out.display()));
        }
        Ok(())
    }

    /// ⌘P 打印：显示系统打印面板与进度面板，用户可选打印机 / 份数 / 页面范围 / 存储为 PDF。
    /// 面板期间 AppKit 跑嵌套事件循环；面板关闭后本函数返回，应用恢复正常事件处理。
    /// 注意：用户「取消」与个别失败都让 `runOperation` 返回 false，系统不提供区分手段；
    /// 按「取消不报错」的约定，这里把 false 一律当取消处理（返回 Ok），不弹错误对话框。
    pub fn run_print(self) -> Result<(), String> {
        let operation = self.build_print_operation(&PrintSpec::interactive(), None)?;
        let ok = operation.runOperation();
        drop(operation);
        drop(self.webview);
        let _ = ok;
        Ok(())
    }
}

#[cfg(test)]
mod print_spec_tests {
    use crate::export::pdf::{A4_HEIGHT, A4_WIDTH, CONTENT_WIDTH, MARGIN, PrintSpec};

    #[test]
    fn silent_save_config_has_no_panels() {
        let spec = PrintSpec::silent_save();
        assert_eq!(spec.paper_width, A4_WIDTH);
        assert_eq!(spec.paper_height, A4_HEIGHT);
        assert_eq!(spec.margin, MARGIN);
        assert!(!spec.shows_print_panel);
        assert!(!spec.shows_progress_panel);
        assert!(!spec.prints_header_footer);
    }

    #[test]
    fn interactive_config_shows_panels_with_same_paper() {
        let spec = PrintSpec::interactive();
        let silent = PrintSpec::silent_save();
        assert!(spec.shows_print_panel);
        assert!(spec.shows_progress_panel);
        assert_eq!(spec.paper_width, silent.paper_width);
        assert_eq!(spec.paper_height, silent.paper_height);
        assert_eq!(spec.margin, silent.margin);
        assert!(!spec.prints_header_footer, "打印不输出页眉页脚");
    }

    #[test]
    fn content_width_is_paper_minus_margins() {
        assert!((CONTENT_WIDTH - (A4_WIDTH - 2.0 * MARGIN)).abs() < 1e-9);
    }
}
