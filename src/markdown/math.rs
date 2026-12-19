//! 公式渲染引擎：MathJax v3（tex-svg.js）在常驻的离屏 WebKit1 `WebView` 里把
//! TeX 源码转成自包含的 SVG 字符串与像素尺寸、基线偏移。
//!
//! MathJax 的 SVG 字体以矢量路径内嵌，无需额外字体；输出用 `currentColor`，
//! gpui 的 `svg()` 元素按单色渲染并跟随 `text_color`，因此公式颜色随主题。
//! 转换是异步的（JS Promise），引擎按队列逐个处理：渲染先显示源码占位，
//! 完成后写入全局缓存并触发重渲染；MathJax 不可用时保持源码显示（无损）。
//!
//! 导出 HTML 复用同一引擎：在主线程前台任务里逐个转换（见 `convert_sync`）。
//!
//! tex-svg.js 来自 npm `mathjax@3.2.2`（Apache-2.0，sha512 已按 registry
//! `dist.integrity` 核对），与许可证文件一起放在 `assets/mathjax/`。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::{App, AsyncApp, Global, WeakEntity};

use crate::editor::markdown_view::MarkdownView;
use crate::markdown::model::math_tex;

/// 缓存上限（按 (tex, 显示模式, 字号) 记；超出后丢弃最早写入的条目）。
const MAX_ENTRIES: usize = 128;
/// 单次转换的超时；超时按错误处理（公式显示源码）。
const JOB_TIMEOUT: Duration = Duration::from_secs(5);
/// 引擎轮询间隔（JS Promise 在主线程事件循环里 resolve）。
const POLL_INTERVAL: Duration = Duration::from_millis(30);
/// 视图等待转换完成的轮询步数上限（超时后强制重渲染一次）。
const VIEW_POLL_STEPS: usize = 100;

/// 一次转换请求的键：TeX、显示模式与字号（半像素粒度，随缩放变化）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MathKey {
    pub tex: String,
    pub display: bool,
    /// 字号 × 2 取整（半像素粒度）。
    pub font_px_x2: u32,
}

impl MathKey {
    pub fn new(tex: impl Into<String>, display: bool, font_px: f32) -> Self {
        Self {
            tex: tex.into(),
            display,
            font_px_x2: (font_px.max(1.0) * 2.0).round() as u32,
        }
    }

    /// 键对应的实际字号。
    pub fn font_px(&self) -> f32 {
        self.font_px_x2 as f32 / 2.0
    }
}

/// 转换结果：SVG 字符串（宽度/高度已写成绝对像素）与基线偏移
/// （SVG 顶部到文字基线的距离；块级公式居中布局不使用它）。
#[derive(Clone, Debug, PartialEq)]
pub struct MathSvg {
    pub svg: String,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
}

/// 缓存状态。
#[derive(Clone, Debug, PartialEq)]
pub enum MathStatus {
    /// 已入队 / 正在转换（渲染先显示源码占位）。
    Pending,
    /// 转换完成。
    Ready(MathSvg),
    /// TeX 解析失败或引擎不可用（公式按源码显示；携带原因供悬停提示）。
    Failed(String),
}

impl MathStatus {
    pub fn ready(&self) -> Option<&MathSvg> {
        match self {
            MathStatus::Ready(svg) => Some(svg),
            _ => None,
        }
    }

    /// 错误原因（TeX 报错 / 引擎不可用）；测试使用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn error(&self) -> Option<&str> {
        match self {
            MathStatus::Failed(message) => Some(message),
            _ => None,
        }
    }
}

/// 解析引擎 JS 返回的 JSON：`{"svg": "...", "w": 12, "h": 3, "b": -1.5}` 或
/// `{"error": "..."}`（不依赖 WebView，用固定样本测试）。
pub fn parse_engine_output(json: &str) -> Result<MathSvg, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("输出解析失败：{err}"))?;
    if let Some(error) = value.get("error").and_then(|error| error.as_str()) {
        return Err(error.to_string());
    }
    let svg = value
        .get("svg")
        .and_then(|svg| svg.as_str())
        .ok_or("输出缺少 svg 字段")?
        .to_string();
    let width = value
        .get("w")
        .and_then(|w| w.as_f64())
        .ok_or("输出缺少 w 字段")? as f32;
    let height = value
        .get("h")
        .and_then(|h| h.as_f64())
        .ok_or("输出缺少 h 字段")? as f32;
    let baseline = value.get("b").and_then(|b| b.as_f64()).unwrap_or(0.0) as f32;
    if svg.is_empty() || width <= 0.0 || height <= 0.0 {
        return Err("SVG 尺寸非法".to_string());
    }
    Ok(MathSvg {
        svg,
        width,
        height,
        baseline,
    })
}

/// 全局缓存与请求队列（主线程访问）。
#[derive(Default)]
pub struct MathCache {
    entries: HashMap<MathKey, MathStatus>,
    /// 写入顺序（容量淘汰用）。
    order: Vec<MathKey>,
    queue: Vec<MathKey>,
}

impl Global for MathCache {}

impl MathCache {
    fn insert(&mut self, key: MathKey, status: MathStatus) {
        if !self.entries.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.entries.insert(key, status);
        while self.order.len() > MAX_ENTRIES {
            let oldest = self.order.remove(0);
            self.entries.remove(&oldest);
        }
    }
}

// ---- macOS 引擎（离屏 WebKit1 + MathJax） ----

#[cfg(target_os = "macos")]
// 旧版 WebKit1 API 标记 deprecated，但离屏同步 JS 求值只有它可用（同 export/pdf.rs）。
#[allow(deprecated)]
mod engine {
    use std::time::Instant;

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{NSString, NSURL};
    use objc2_web_kit::WebView;

    use super::{MathKey, MathStatus, JOB_TIMEOUT};

    const TEX_SVG_JS: &[u8] = include_bytes!("../../assets/mathjax/tex-svg.js");

    /// MathJax 配置 + 引擎 JS（`window.MathJax` 必须在 tex-svg.js 之前配置）。
    pub(super) fn page_html() -> String {
        let script = String::from_utf8_lossy(TEX_SVG_JS);
        format!(
            r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"></head><body>
<div id="holder" style="position:absolute;left:-10000px;top:0"></div>
<script>
window.__pd_ready = false;
window.__pd_done = false;
window.__pd_out = "";
window.MathJax = {{
  tex: {{ displayMath: [["$$", "$$"]] }},
  svg: {{ fontCache: "none" }},
  startup: {{ typeset: false }},
}};
</script>
<script>{script}</script>
<script>
if (window.MathJax && MathJax.startup && MathJax.startup.promise) {{
  MathJax.startup.promise.then(function () {{ window.__pd_ready = true; }})
    .catch(function (err) {{
      window.__pd_out = JSON.stringify({{error: "MathJax 启动失败：" + err}});
      window.__pd_ready = true;
    }});
}} else {{
  window.__pd_out = JSON.stringify({{error: "MathJax 未加载"}});
  window.__pd_ready = true;
}}
window.__pd_math = function (tex, display, px) {{
  window.__pd_done = false;
  window.__pd_out = "";
  MathJax.tex2svgPromise(tex, {{ display: !!display }}).then(function (node) {{
    var holder = document.getElementById("holder");
    holder.innerHTML = "";
    holder.style.fontSize = px + "px";
    holder.appendChild(node);
    var svg = node.querySelector("svg");
    if (!svg) {{ throw new Error("没有 SVG 输出"); }}
    // TeX 编译错误（merror 节点）：按失败处理，公式回退源码显示。
    var bad = node.querySelector("[data-mjx-error]");
    if (bad) {{ throw new Error(bad.getAttribute("data-mjx-error")); }}
    var rect = svg.getBoundingClientRect();
    var va = parseFloat(getComputedStyle(svg).verticalAlign);
    if (isNaN(va)) {{ va = 0; }}
    svg.removeAttribute("style");
    svg.setAttribute("width", rect.width);
    svg.setAttribute("height", rect.height);
    window.__pd_out = JSON.stringify({{
      svg: svg.outerHTML,
      w: rect.width,
      h: rect.height,
      b: rect.height + va
    }});
    window.__pd_done = true;
  }}).catch(function (err) {{
    window.__pd_out = JSON.stringify({{ error: String(err && err.message || err) }});
    window.__pd_done = true;
  }});
}};
</script>
</body></html>
"#
        )
    }

    /// 引擎状态机：Loading（MathJax 加载中）→ Idle ↔ Busy；初始化失败为 Broken。
    pub(super) enum EngineState {
        Loading,
        Idle,
        Busy {
            /// 当前任务的键（队列队首对账用；轮询只依赖 done 标志）。
            #[allow(dead_code)]
            current: MathKey,
            started_at: Instant,
        },
        Broken(String),
    }

    pub(super) struct Engine {
        pub webview: Option<Retained<WebView>>,
        pub state: EngineState,
    }

    impl Engine {
        /// 创建离屏 WebView 并加载 MathJax 页面（主线程）。
        fn start() -> Engine {
            let failure = |reason: String| Engine {
                webview: None,
                state: EngineState::Broken(reason),
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return failure("非主线程".to_string());
            };
            let frame = CGRect::new(CGPoint::ZERO, CGSize::new(800.0, 400.0));
            let Some(webview) = (unsafe {
                WebView::initWithFrame_frameName_groupName(
                    WebView::alloc(mtm),
                    frame,
                    None,
                    None,
                )
            }) else {
                return failure("无法创建离屏 WebView".to_string());
            };
            let Some(main_frame) = (unsafe { webview.mainFrame() }) else {
                return failure("无法获取 WebKit 主 frame".to_string());
            };
            let html = NSString::from_str(&page_html());
            let base_url = NSURL::URLWithString(&NSString::from_str("about:blank"));
            unsafe { main_frame.loadHTMLString_baseURL(Some(&html), base_url.as_deref()) };
            Engine {
                webview: Some(webview),
                state: EngineState::Loading,
            }
        }

        /// 执行同步 JS，返回字符串结果。
        fn eval(&self, script: &str) -> Option<String> {
            let webview = self.webview.as_ref()?;
            let script_ns = NSString::from_str(script);
            let result = unsafe {
                webview.stringByEvaluatingJavaScriptFromString(Some(&script_ns))
            };
            if result.is_none() {
                log::debug!("math engine: JS 返回空 {script}");
            }
            result.map(|text| text.to_string())
        }

        fn ready(&self) -> bool {
            self.eval("window.__pd_ready === true")
                .is_some_and(|text| text == "true")
        }

        /// 启动一个转换任务（仅在 Loading→Idle 且 MathJax 就绪时调用）。
        fn begin(&mut self, key: &MathKey) {
            let tex = serde_json::to_string(&key.tex).unwrap_or_else(|_| "\"\"".to_string());
            let script = format!("window.__pd_math({}, {}, {})", tex, key.display, key.font_px());
            self.eval(&script);
            self.state = EngineState::Busy {
                current: key.clone(),
                started_at: Instant::now(),
            };
        }

        /// Busy 状态下轮询一次：完成返回结果，超时返回失败，否则继续等待。
        fn poll_busy(&mut self) -> Option<MathStatus> {
            let EngineState::Busy { started_at, .. } = self.state else {
                return None;
            };
            let done = self
                .eval("window.__pd_done === true")
                .is_some_and(|text| text == "true");
            if done {
                let out = self.eval("window.__pd_out").unwrap_or_default();
                self.state = EngineState::Idle;
                return Some(
                    super::parse_engine_output(&out)
                        .map_or_else(MathStatus::Failed, MathStatus::Ready),
                );
            }
            if started_at.elapsed() > JOB_TIMEOUT {
                self.state = EngineState::Idle;
                return Some(MathStatus::Failed("公式渲染超时".to_string()));
            }
            None
        }
    }

    use std::cell::RefCell;

    thread_local! {
        /// 引擎与主线程同生命周期；第一次用到才创建 WebView。
        static ENGINE: RefCell<Engine> = RefCell::new(Engine::start());
    }

    fn with_engine<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
        ENGINE.with(|engine| f(&mut engine.borrow_mut()))
    }

        /// 队列推进一步：Loading→Idle 转换、Idle 取队首开任务、Busy 收割结果。
    /// 返回 `Some((键, 结果))` 表示队首任务已完成。
    pub(super) fn step(head: Option<&MathKey>) -> Option<(MathKey, MathStatus)> {
        with_engine(|engine| match &mut engine.state {
            EngineState::Loading => {
                let ready = engine.ready();
                if ready {
                    log::debug!("math engine: MathJax 就绪");
                    engine.state = EngineState::Idle;
                } else {
                    static LAST_LOG: std::sync::OnceLock<std::time::Instant> =
                        std::sync::OnceLock::new();
                    let last = LAST_LOG.get_or_init(std::time::Instant::now);
                    if last.elapsed() > std::time::Duration::from_secs(1) {
                        log::debug!(
                            "math engine: 等待就绪 pd_ready={:?} doc={:?}",
                            engine.eval("window.__pd_ready"),
                            engine.eval("document.readyState"),
                        );
                        LAST_LOG.set(std::time::Instant::now()).ok();
                    }
                }
                None
            }
            EngineState::Idle => {
                let key = head?.clone();
                if !engine.ready() {
                    return None;
                }
                log::debug!("math engine: 开始转换 {:?}", key.tex);
                engine.begin(&key);
                None
            }
            EngineState::Broken(reason) => head.map(|key| {
                (key.clone(), MathStatus::Failed(reason.clone()))
            }),
            EngineState::Busy { .. } => {
                let outcome = engine.poll_busy();
                outcome.map(|status| {
                    let EngineState::Idle = engine.state else {
                        unreachable!("poll_busy 结束后回到 Idle");
                    };
                    let key = head.expect("Busy 状态下队列非空").clone();
                    log::debug!(
                        "math engine: 完成 {:?} -> {}",
                        key.tex,
                        match &status {
                            MathStatus::Ready(svg) => format!("SVG {}x{}", svg.width, svg.height),
                            MathStatus::Failed(reason) => format!("失败 {reason}"),
                            MathStatus::Pending => "pending".to_string(),
                        }
                    );
                    (key, status)
                })
            }
        })
    }
}

/// 驱动任务运行标记（避免重复 spawn）。
struct MathDriverRunning;

impl Global for MathDriverRunning {}

/// 查询（查询即注册请求）；未就绪的键自动入队并启动驱动任务。
pub fn status_for(key: &MathKey, cx: &mut App) -> MathStatus {
    let status = {
        let cache = cx.global_mut::<MathCache>();
        match cache.entries.get(key) {
            Some(status) => status.clone(),
            None => {
                if !cache.queue.contains(key) {
                    cache.queue.push(key.clone());
                }
                MathStatus::Pending
            }
        }
    };
    start_driver(cx);
    status
}

/// 启动 / 确保驱动任务在跑（队列清空后自动退出）。
fn start_driver(cx: &mut App) {
    if cx.has_global::<MathDriverRunning>() {
        return;
    }
    cx.set_global(MathDriverRunning);
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let keep_running = cx.update(|cx| {
                let cache = cx.global_mut::<MathCache>();
                let head = cache.queue.first().cloned();
                match engine_step(head.as_ref()) {
                    Some((key, status)) => {
                        cache.insert(key, status);
                        let _ = cache.queue.remove(0);
                    }
                    None => {}
                }
                let keep = !cache.queue.is_empty();
                if !keep {
                    cx.remove_global::<MathDriverRunning>();
                }
                keep
            });
            if !keep_running {
                break;
            }
            cx.background_executor().timer(POLL_INTERVAL).await;
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn engine_step(head: Option<&MathKey>) -> Option<(MathKey, MathStatus)> {
    engine::step(head)
}

#[cfg(not(target_os = "macos"))]
fn engine_step(head: Option<&MathKey>) -> Option<(MathKey, MathStatus)> {
    head.map(|key| {
        (
            key.clone(),
            // 非 mac 没有 WebKit 离屏渲染：公式块按源码显示（render 层处理 Failed）。
            MathStatus::Failed("公式渲染目前仅在 macOS 上提供".to_string()),
        )
    })
}

/// 导出路径的异步上下文抽象：`AsyncApp`（导出 HTML 的保存流程）与
/// `AsyncWindowContext`（导出 PDF / 图片 / 打印）都能访问全局缓存与引擎。
pub trait MathContext {
    fn math_update<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> Option<R>;
    fn math_timer(&mut self) -> impl std::future::Future<Output = ()>;
}

impl MathContext for AsyncApp {
    fn math_update<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        Some(self.update(f))
    }

    async fn math_timer(&mut self) {
        self.background_executor().timer(POLL_INTERVAL).await;
    }
}

impl MathContext for gpui_kit::AsyncWindowContext {
    fn math_update<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        // 窗口关闭后导出流程可能仍在收尾：关闭即放弃转换。
        self.update(|_window, cx| f(cx)).ok()
    }

    async fn math_timer(&mut self) {
        self.background_executor().timer(POLL_INTERVAL).await;
    }
}

/// 视图侧请求：注册请求并派一个轻量轮询任务，转换完成后通知视图重渲染。
pub fn request_and_refresh(key: MathKey, weak_view: WeakEntity<MarkdownView>, cx: &mut App) {
    let _ = status_for(&key, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        for _ in 0..VIEW_POLL_STEPS {
            cx.background_executor().timer(POLL_INTERVAL).await;
            let done = cx.update(|cx| {
                let cache = cx.global_mut::<MathCache>();
                !matches!(cache.entries.get(&key), Some(MathStatus::Pending) | None)
            });
            if done {
                break;
            }
        }
        let _ = weak_view.update(cx, |_view, cx| cx.notify());
    })
    .detach();
}

/// 导出用同步转换：入队后在前台任务里反复轮询，直到拿到结果或超时。
/// 调用方必须在主线程前台异步任务里 await（每次等待让出事件循环）。
pub async fn convert_sync(key: MathKey, cx: &mut impl MathContext) -> Option<MathSvg> {
    let deadline = Instant::now() + JOB_TIMEOUT * 2;
    let _ = cx.math_update(|cx| status_for(&key, cx));
    loop {
        let Some(status) = cx.math_update(|cx| status_for(&key, cx)) else {
            return None;
        };
        if let Some(svg) = status.ready() {
            return Some(svg.clone());
        }
        if let MathStatus::Failed(_) = status {
            // Pending 之外的失败是最终结果（引擎不可用 / TeX 错误 / 超时）。
            return None;
        }
        if Instant::now() > deadline {
            return None;
        }
        cx.math_timer().await;
    }
}

/// 导出 HTML 用的公式块替换：把每个顶层 `BlockKind::Math` 块的源码替换成
/// 自包含的 `<div class="math-display"><svg …>` 标记（HTML 块，pulldown-cmark
/// 原样输出）。转换失败时保留原源码（无损回退）。在前台任务里调用。
pub async fn markdown_with_math_svg(
    markdown: &str,
    font_px: f32,
    color_hex: &str,
    cx: &mut impl MathContext,
) -> String {
    let doc = crate::markdown::model::MarkdownText::parse(markdown);
    let math_blocks: Vec<(String, String)> = doc
        .blocks
        .iter()
        .filter(|block| matches!(block.kind, crate::markdown::model::BlockKind::Math))
        .map(|block| (math_tex(&block.source), block.source.clone()))
        .collect();
    if math_blocks.is_empty() {
        return markdown.to_string();
    }
    let mut out = markdown.to_string();
    for (tex, original) in math_blocks {
        let key = MathKey::new(&tex, true, font_px);
        let Some(svg) = convert_sync(key, cx).await else {
            continue;
        };
        // MathJax 的 svg 元素自带 glyph 单位的 viewBox（引擎已把宽高改写成
        // 像素、去掉 vertical-align 样式），直接原样内联；颜色用外层 div 的
        // color 让 `currentColor` 跟随主题。
        let markup = format!(
            "<div class=\"math-display\" style=\"color:{color_hex}\">{}</div>",
            svg.svg
        );
        if let Some(position) = out.find(&original) {
            out.replace_range(position..position + original.len(), &markup);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    // 测试模块不使用 `use super::*`（gpui 生成的巨型枚举会拖垮 rustc）。
    use super::{parse_engine_output, MathKey, MathStatus, MathSvg, MAX_ENTRIES};

    #[test]
    fn engine_output_parses_svg_size_baseline() {
        let svg = parse_engine_output(
            r#"{"svg":"<svg xmlns=\"x\"><g/><path/></svg>","w":123.5,"h":45.25,"b":-2.5}"#,
        )
        .expect("parses");
        assert_eq!(svg.svg, "<svg xmlns=\"x\"><g/><path/></svg>");
        assert!((svg.width - 123.5).abs() < 1e-6);
        assert!((svg.height - 45.25).abs() < 1e-6);
        assert!((svg.baseline - (-2.5)).abs() < 1e-6);
    }

    #[test]
    fn engine_output_parses_error() {
        let err = parse_engine_output(r#"{"error":"TeX parse error: Undefined control"}"#)
            .expect_err("should be error");
        assert!(err.contains("Undefined control"));
    }

    #[test]
    fn engine_output_rejects_bad_json_and_missing_fields() {
        assert!(parse_engine_output("not json").is_err());
        assert!(parse_engine_output(r#"{"w":1,"h":2}"#).is_err());
        assert!(parse_engine_output(r#"{"svg":"<a/>"}"#).is_err());
        assert!(parse_engine_output(r#"{"svg":"","w":1,"h":2}"#).is_err());
        assert!(parse_engine_output(r#"{"svg":"<a/>","w":0,"h":2}"#).is_err());
    }

    #[test]
    fn math_key_font_px_half_pixel_granularity() {
        let key = MathKey::new("x", true, 15.86);
        assert_eq!(key.font_px_x2, 32);
        assert!((key.font_px() - 16.0).abs() < 1e-6);
        assert_eq!(key, MathKey::new("x", true, 16.0));
        assert_ne!(MathKey::new("x", true, 16.0), MathKey::new("x", false, 16.0));
        assert_ne!(MathKey::new("x", true, 16.0), MathKey::new("y", true, 16.0));
    }

    #[test]
    fn status_accessors() {
        let ready = MathStatus::Ready(MathSvg {
            svg: "<a/>".to_string(),
            width: 1.0,
            height: 1.0,
            baseline: 0.0,
        });
        assert!(ready.ready().is_some());
        assert!(ready.error().is_none());
        assert!(MathStatus::Pending.ready().is_none());
        assert_eq!(MathStatus::Failed("boom".to_string()).error(), Some("boom"));
    }

    #[test]
    fn cache_capacity_constant_is_pinned() {
        assert_eq!(MAX_ENTRIES, 128);
    }
}
