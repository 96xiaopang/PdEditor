//! pandoc 探测与子进程运行器：pandoc 导出、导入与自定义导出命令共用。
//!
//! 纯逻辑 + 可注入探测，全部可单测。子进程用独立线程读 stdout/stderr 并在
//! 超时后强杀，避免管道塞满死锁与进程残留。Markdown 源码一律通过标准输入
//! 传给导出命令；导入走文件路径输入、从 stdout 读取结果。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 导出 / 导入 / 自定义命令的超时。
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(120);
/// `pandoc --version` 探测超时。
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// 登录 shell 探测 PATH 的超时（只做一次并缓存结果）。
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(3);

/// 超时时长：默认 120 秒；仅 debug 构建可用 `PD_EDITOR_TEST_EXPORT_TIMEOUT_SECS`
/// 缩短（自动化验证超时路径用，正常不设置）。
pub fn export_timeout() -> Duration {
    if cfg!(debug_assertions)
        && let Ok(secs) = std::env::var("PD_EDITOR_TEST_EXPORT_TIMEOUT_SECS")
        && let Ok(secs) = secs.parse::<u64>()
        && secs > 0
    {
        return Duration::from_secs(secs);
    }
    EXPORT_TIMEOUT
}

// ---- 导出格式 ----

/// 「文件 › 导出」里基于 pandoc 的目标格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PandocFormat {
    Docx,
    Odt,
    Epub,
    Rtf,
    Latex,
}

impl PandocFormat {
    pub const ALL: [PandocFormat; 5] = [
        PandocFormat::Docx,
        PandocFormat::Odt,
        PandocFormat::Epub,
        PandocFormat::Rtf,
        PandocFormat::Latex,
    ];

    /// 输出文件扩展名。
    pub fn ext(self) -> &'static str {
        match self {
            PandocFormat::Docx => "docx",
            PandocFormat::Odt => "odt",
            PandocFormat::Epub => "epub",
            PandocFormat::Rtf => "rtf",
            PandocFormat::Latex => "tex",
        }
    }

    /// pandoc 的 `-t` 目标格式名。
    pub fn target(self) -> &'static str {
        match self {
            PandocFormat::Docx => "docx",
            PandocFormat::Odt => "odt",
            PandocFormat::Epub => "epub",
            PandocFormat::Rtf => "rtf",
            PandocFormat::Latex => "latex",
        }
    }

    /// 状态栏 / 对话框里显示的格式名。
    pub fn display(self) -> &'static str {
        match self {
            PandocFormat::Docx => "Word",
            PandocFormat::Odt => "OpenOffice",
            PandocFormat::Epub => "EPUB",
            PandocFormat::Rtf => "RTF",
            PandocFormat::Latex => "LaTeX",
        }
    }

    /// 菜单项文字（对齐 Typora）。
    pub fn menu_label(self) -> String {
        format!("{} (.{})", self.display(), self.ext())
    }
}

// ---- 导入格式 ----

/// 「文件 › 导入」子菜单项；共用一个处理函数，仅扩展名 / pandoc 输入格式不同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Docx,
    Odt,
    Html,
    Epub,
    Latex,
    Rst,
    Opml,
    Org,
    Textile,
}

impl ImportKind {
    pub const ALL: [ImportKind; 9] = [
        ImportKind::Docx,
        ImportKind::Odt,
        ImportKind::Html,
        ImportKind::Epub,
        ImportKind::Latex,
        ImportKind::Rst,
        ImportKind::Opml,
        ImportKind::Org,
        ImportKind::Textile,
    ];

    pub fn display(self) -> &'static str {
        match self {
            ImportKind::Docx => "Word",
            ImportKind::Odt => "OpenOffice",
            ImportKind::Html => "HTML",
            ImportKind::Epub => "EPUB",
            ImportKind::Latex => "LaTeX",
            ImportKind::Rst => "reStructuredText",
            ImportKind::Opml => "OPML",
            ImportKind::Org => "Org-Mode",
            ImportKind::Textile => "Textile",
        }
    }

    /// pandoc 的 `-f` 输入格式名。
    pub fn pandoc_format(self) -> &'static str {
        match self {
            ImportKind::Docx => "docx",
            ImportKind::Odt => "odt",
            ImportKind::Html => "html",
            ImportKind::Epub => "epub",
            ImportKind::Latex => "latex",
            ImportKind::Rst => "rst",
            ImportKind::Opml => "opml",
            ImportKind::Org => "org",
            ImportKind::Textile => "textile",
        }
    }

    /// 可识别的文件扩展名（小写）。
    pub fn exts(self) -> &'static [&'static str] {
        match self {
            ImportKind::Docx => &["docx"],
            ImportKind::Odt => &["odt"],
            ImportKind::Html => &["html", "htm"],
            ImportKind::Epub => &["epub"],
            ImportKind::Latex => &["tex", "ltx"],
            ImportKind::Rst => &["rst"],
            ImportKind::Opml => &["opml"],
            ImportKind::Org => &["org"],
            ImportKind::Textile => &["textile"],
        }
    }

    /// 菜单项文字（对齐 Typora，带省略号）。
    pub fn menu_label(self) -> String {
        match self {
            ImportKind::Opml => "OPML…".to_string(),
            other => format!("{} (.{})…", other.display(), other.exts()[0]),
        }
    }

    /// 按扩展名推断导入格式；识别不了返回 None（弹错误对话框）。
    pub fn from_path(path: &Path) -> Option<ImportKind> {
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())?;
        ImportKind::ALL.into_iter().find(|kind| kind.exts().contains(&ext.as_str()))
    }
}

// ---- 命令行构造 ----

/// 导出参数：Markdown 源码从 stdin 进入，结果写 `-o` 输出路径。
/// 按需开启 GFM 扩展（任务列表与裸链接自动识别；管道表格 / 删除线
/// 在 pandoc markdown 里默认开启，不重复传）。`-s` standalone 与 Typora 一致：
/// pandoc 3.x 的 rtf writer 不加 `-s` 只输出片段、没有 `{\rtf` 头。
pub fn export_args(format: PandocFormat, out_path: &Path) -> Vec<String> {
    vec![
        "-f".into(),
        "markdown+task_lists+autolink_bare_uris".into(),
        "-t".into(),
        format.target().into(),
        "-s".into(),
        "-o".into(),
        out_path.to_string_lossy().into_owned(),
    ]
}

/// 导入参数：源文件路径输入，stdout 输出 GFM；`--wrap=none` 让标题保持
/// ATX 风格且不做硬换行；`--extract-media=.`（配合工作目录 = 媒体目录）
/// 把 docx/epub 里的媒体解到 `media/` 并把引用写成相对路径。
pub fn import_args(kind: ImportKind, src_path: &Path, extract_media: bool) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-f".into(),
        kind.pandoc_format().into(),
        "-t".into(),
        "gfm".into(),
        "--wrap=none".into(),
    ];
    if extract_media {
        args.push("--extract-media=.".into());
    }
    args.push(src_path.to_string_lossy().into_owned());
    args
}

/// 输出路径按 `ext` 补全扩展名（已有正确扩展名时不动；ext 为空时原样返回）。
pub fn ensure_ext(path: PathBuf, ext: &str) -> PathBuf {
    let ext = ext.trim().trim_start_matches('.');
    if ext.is_empty() {
        return path;
    }
    let matches = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(ext));
    if matches {
        path
    } else {
        PathBuf::from(format!("{}.{}", path.to_string_lossy(), ext))
    }
}

// ---- 占位符与 shell 转义 ----

/// shell 转义：路径里可能有空格、引号、`$`、反引号。
/// 类 Unix 走 POSIX 单引号规则；Windows 的自定义导出命令由 `cmd /C` 执行，
/// 用双引号包裹并把内嵌双引号写成 `""`。
pub fn shell_quote(text: &str) -> String {
    #[cfg(windows)]
    {
        format!("\"{}\"", text.replace('"', "\"\""))
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// 自定义导出命令的占位符替换。`output_path` 缺省时保留占位符原样。
/// 路径统一做单引号转义，避免空格 / 引号 / `$` / 反引号破坏命令。
pub fn substitute_placeholders(
    command: &str,
    output_path: Option<&Path>,
    filename: &str,
    doc_dir: Option<&Path>,
) -> String {
    let mut out = command.to_string();
    if let Some(path) = output_path {
        out = out.replace("${outputPath}", &shell_quote(&path.to_string_lossy()));
    }
    out = out.replace("${filename}", &shell_quote(filename));
    if let Some(dir) = doc_dir {
        out = out.replace("${docDir}", &shell_quote(&dir.to_string_lossy()));
    }
    out
}

/// 截取文本末尾（错误对话框显示 stderr 末尾部分），超出时以 `…` 开头。
pub fn tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let skip = count - max_chars;
    format!("…{}", text.chars().skip(skip).collect::<String>())
}

// ---- 子进程运行器 ----

#[derive(Debug, Default)]
pub struct RunOutcome {
    /// `None` = 超时被杀或等待失败。
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub timed_out: bool,
    pub spawn_error: Option<String>,
}

impl RunOutcome {
    pub fn success(&self) -> bool {
        self.spawn_error.is_none() && !self.timed_out && self.exit_code == Some(0)
    }
}

/// 运行外部命令：stdin 可选写入文本（独立线程），stdout / stderr 各用独立
/// 线程读完整输出（防管道塞满死锁）；超过 `timeout` 杀掉整个进程组
/// （子进程放进独立进程组，孙进程不会残留并继续占住管道）。
pub fn run_process(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    stdin_text: Option<&str>,
    timeout: Duration,
) -> RunOutcome {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        // 独立进程组：超时后整组强杀（sh -c 的 sleep 等孙进程也会被清掉）。
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        // CREATE_NEW_PROCESS_GROUP 让子进程脱离调用方的控制台组，
        // 超时后 taskkill /T 才能把整棵树连同孙进程一起清掉。
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            return RunOutcome {
                spawn_error: Some(err.to_string()),
                ..RunOutcome::default()
            };
        }
    };
    let stdin_handle = child.stdin.take();
    let stdin_text = stdin_text.map(str::to_string);
    let stdin_thread = std::thread::spawn(move || {
        if let (Some(mut stdin), Some(text)) = (stdin_handle, stdin_text) {
            let _ = stdin.write_all(text.as_bytes());
        }
        // drop 关闭管道：子进程读到 EOF。
    });
    let stdout_handle = child.stdout.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut stdout) = stdout_handle {
            let _ = stdout.read_to_end(&mut buffer);
        }
        buffer
    });
    let stderr_handle = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut stderr) = stderr_handle {
            let _ = stderr.read_to_end(&mut buffer);
        }
        buffer
    });

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    kill_process_tree(&mut child);
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };
    let _ = stdin_thread.join();
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    RunOutcome {
        exit_code: status.and_then(|status| status.code()),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        timed_out,
        spawn_error: None,
    }
}

/// 超时清理：unix 上按进程组强杀（`/bin/kill -9 -<pgid>`，pgid = 子进程 pid）；
/// Windows 用 `taskkill /T /F` 连同整棵子进程树一起强杀。
/// 杀完等待子进程退出，保证不留残留。
fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // process_group(0) 让子进程成为组长：组 id 就是子进程 pid。
        let _ = Command::new("/bin/kill")
            .args(["-9".to_string(), format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        // /T 连带子进程树、/F 强制终止；进程已退出时 taskkill 报错，忽略即可。
        let _ = Command::new("taskkill")
            .args(["/PID".to_string(), child.id().to_string(), "/T".to_string(), "/F".to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// 把运行结果折叠成 `Result<(), String>`：失败时带 stderr 末尾。
fn finish_run(outcome: RunOutcome, label: &str) -> Result<(), String> {
    if let Some(err) = outcome.spawn_error {
        return Err(format!("无法启动 {label}：{err}"));
    }
    if outcome.timed_out {
        return Err(format!(
            "{label} 超时（{} 秒），进程已终止",
            export_timeout().as_secs()
        ));
    }
    if outcome.exit_code != Some(0) {
        let message = tail(outcome.stderr.trim(), 600);
        return if message.is_empty() {
            Err(format!(
                "{label} 运行失败（退出码 {}）",
                outcome.exit_code.unwrap_or(-1)
            ))
        } else {
            Err(message)
        };
    }
    Ok(())
}

// ---- 探测 ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PandocInfo {
    pub path: PathBuf,
    pub version: String,
}

/// 探测候选：`PD_EDITOR_PANDOC` → PATH → 各平台常见安装位置。
/// （macOS 从 Finder 启动的应用 PATH 很短，后面的候选是给那种场景兜底的。）
fn detect_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(value) = std::env::var_os("PD_EDITOR_PANDOC")
        && !value.is_empty()
    {
        candidates.push(PathBuf::from(value));
    }
    #[cfg(windows)]
    {
        for dir in path_dirs() {
            candidates.push(dir.join("pandoc.exe"));
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(program_files).join("Pandoc").join("pandoc.exe"));
        }
        if let Some(local) = dirs::data_local_dir() {
            candidates.push(local.join("Pandoc").join("pandoc.exe"));
        }
    }
    #[cfg(not(windows))]
    {
        for dir in path_dirs() {
            candidates.push(dir.join("pandoc"));
        }
        #[cfg(target_os = "macos")]
        {
            candidates.push(PathBuf::from("/opt/homebrew/bin/pandoc"));
            candidates.push(PathBuf::from("/usr/local/bin/pandoc"));
        }
        #[cfg(target_os = "linux")]
        {
            candidates.push(PathBuf::from("/usr/local/bin/pandoc"));
            if let Some(home) = dirs::home_dir() {
                candidates.push(home.join(".local/bin/pandoc"));
                candidates.push(home.join(".cargo/bin/pandoc"));
            }
        }
    }
    candidates
}

/// `PATH` 里的目录列表（空 / 不存在时返回空）。
fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default()
}

/// 运行 `pandoc --version` 确认可执行并取版本号（首行 `pandoc 3.11`）。
fn probe_version(path: &Path) -> Option<String> {
    let outcome = run_process(
        &path.to_string_lossy(),
        &["--version".to_string()],
        None,
        None,
        VERSION_PROBE_TIMEOUT,
    );
    if !outcome.success() {
        return None;
    }
    let first_line = String::from_utf8_lossy(&outcome.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let version = first_line
        .split_whitespace()
        .nth(1)
        .unwrap_or(&first_line)
        .to_string();
    Some(version)
}

/// 登录 shell 的 PATH 里找 pandoc（只做一次并缓存；失败也缓存，避免每次导出都拉起 shell）。
/// 仅类 Unix：Windows 没有登录 shell 概念。
#[cfg(unix)]
fn login_shell_pandoc() -> &'static Option<PathBuf> {
    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        let outcome = run_process(
            &shell,
            &["-lic".to_string(), "command -v pandoc".to_string()],
            None,
            None,
            LOGIN_SHELL_TIMEOUT,
        );
        if !outcome.success() {
            return None;
        }
        let path = String::from_utf8_lossy(&outcome.stdout).trim().to_string();
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    })
}

/// 按顺序探测 pandoc：候选路径逐个 `--version`，全部失败再试登录 shell PATH。
pub fn detect() -> Option<PandocInfo> {
    // 测试钩子（仅 debug 构建）：强制当作未安装，验证「需要 pandoc」说明对话框
    // 与偏好设置里的未安装状态（机器上装了 pandoc 时无法用环境变量模拟缺失）。
    if cfg!(debug_assertions) && std::env::var_os("PD_EDITOR_TEST_NO_PANDOC").is_some() {
        return None;
    }
    let mut candidates = detect_candidates();
    #[cfg(unix)]
    candidates.extend(login_shell_pandoc().clone());
    detect_with(candidates, probe_version)
}

/// 可注入的探测（单测用假候选路径与假探针）。
pub fn detect_with<I: IntoIterator<Item = PathBuf>>(
    candidates: I,
    probe: fn(&Path) -> Option<String>,
) -> Option<PandocInfo> {
    for candidate in candidates {
        // 环境变量指向的路径允许带参数形态之外的一切；至少要存在。
        if !candidate.is_file() {
            continue;
        }
        if let Some(version) = probe(&candidate) {
            return Some(PandocInfo {
                path: candidate,
                version,
            });
        }
    }
    None
}

// ---- 高层流程 ----

/// pandoc 导出：Markdown 源码走 stdin，工作目录 = 文档所在目录（相对图片可解析）。
pub fn run_export(
    info: &PandocInfo,
    format: PandocFormat,
    out_path: &Path,
    markdown: &str,
    cwd: Option<&Path>,
) -> Result<(), String> {
    let args = export_args(format, out_path);
    let outcome = run_process(
        &info.path.to_string_lossy(),
        &args,
        cwd,
        Some(markdown),
        export_timeout(),
    );
    finish_run(outcome, format.display())
}

/// 导入结果：GFM Markdown + 媒体目录（文档里的相对引用以此为基准目录）。
pub struct ImportOutcome {
    pub markdown: String,
    pub media_dir: Option<PathBuf>,
}

/// pandoc 导入：源文件路径输入，stdout 读回 GFM；`media_base` 非空时把
/// 容器里的媒体解到该目录并把引用写成相对路径。
pub fn run_import(
    info: &PandocInfo,
    kind: ImportKind,
    src_path: &Path,
    media_base: Option<&Path>,
) -> Result<ImportOutcome, String> {
    // pandoc 的工作目录必须已存在（spawn 对不存在的 cwd 直接报错）。
    if let Some(dir) = media_base {
        std::fs::create_dir_all(dir)
            .map_err(|err| format!("无法创建导入媒体目录 {}：{err}", dir.display()))?;
    }
    let args = import_args(kind, src_path, media_base.is_some());
    let outcome = run_process(
        &info.path.to_string_lossy(),
        &args,
        media_base,
        None,
        export_timeout(),
    );
    if let Some(err) = outcome.spawn_error {
        return Err(format!("无法启动 pandoc：{err}"));
    }
    if outcome.timed_out {
        return Err(format!(
            "从 {} 导入超时（{} 秒），进程已终止",
            kind.display(),
            export_timeout().as_secs()
        ));
    }
    if outcome.exit_code != Some(0) {
        let message = tail(outcome.stderr.trim(), 600);
        return if message.is_empty() {
            Err(format!(
                "从 {} 导入失败（退出码 {}）",
                kind.display(),
                outcome.exit_code.unwrap_or(-1)
            ))
        } else {
            Err(message)
        };
    }
    let markdown = String::from_utf8_lossy(&outcome.stdout).into_owned();
    if markdown.trim().is_empty() {
        return Err(format!("从 {} 导入的转换结果为空", kind.display()));
    }
    Ok(ImportOutcome {
        markdown,
        media_dir: media_base.map(Path::to_path_buf),
    })
}

/// 自定义导出命令：类 Unix 用 `/bin/sh -c`，Windows 用 `cmd /C`；
/// Markdown 源码走 stdin，工作目录 = 文档所在目录（没有时由调用方传主目录）。
pub fn run_custom_command(command: &str, cwd: Option<&Path>, markdown: &str) -> Result<(), String> {
    #[cfg(windows)]
    let (program, args) = (
        "cmd",
        vec!["/C".to_string(), command.to_string()],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        "/bin/sh",
        vec!["-c".to_string(), command.to_string()],
    );
    let outcome = run_process(program, &args, cwd, Some(markdown), export_timeout());
    finish_run(outcome, "自定义导出命令")
}

// ---- 导入媒体 ----

/// 首次另存为时把 `media/` 从临时媒体目录移动到 `<保存目录>/<文档名>.assets/media`。
/// 移动失败时保留临时目录（文档里的链接仍指向它，预览不失效）。
pub fn move_import_media(media_dir: &Path, save_dir: &Path, stem: &str) -> Result<(), String> {
    let source = media_dir.join("media");
    if !source.exists() {
        // 没有媒体（纯文本文档）：无需移动。
        return Ok(());
    }
    let target_root = save_dir.join(format!("{stem}.assets"));
    std::fs::create_dir_all(&target_root).map_err(|err| err.to_string())?;
    let target = target_root.join("media");
    if target.exists() {
        return Err(format!("目标 {} 已存在", target.display()));
    }
    match std::fs::rename(&source, &target) {
        Ok(()) => {}
        Err(_) => {
            // 跨卷 rename 失败：递归复制后删除。
            copy_dir_recursive(&source, &target).map_err(|err| {
                let _ = std::fs::remove_dir_all(&target);
                err
            })?;
            std::fs::remove_dir_all(&source).map_err(|err| err.to_string())?;
        }
    }
    // 临时媒体目录空了就顺手删掉；删不掉不影响结果。
    let _ = std::fs::remove_dir(media_dir);
    Ok(())
}

/// 递归复制目录（跨卷移动的兜底）。
fn copy_dir_recursive(source: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|err| err.to_string())?;
    for entry in std::fs::read_dir(source).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let entry_type = entry.file_type().map_err(|err| err.to_string())?;
        let dest = target.join(entry.file_name());
        if entry_type.is_dir() {
            copy_dir_recursive(&entry.path(), &dest)?;
        } else {
            std::fs::copy(entry.path(), &dest).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

/// 首次另存为后重写文档里的媒体引用：`media/…` → `<prefix>/media/…`
/// （pandoc 可能写出 `./media/…`；同时处理 Markdown 链接与 HTML 属性两种写法）。
pub fn rewrite_media_links(text: &str, prefix: &str) -> String {
    let pairs = [
        ("](./media/", format!("]({prefix}/media/")),
        ("](media/", format!("]({prefix}/media/")),
        ("src=\"./media/", format!("src=\"{prefix}/media/")),
        ("src=\"media/", format!("src=\"{prefix}/media/")),
        ("src='./media/", format!("src='{prefix}/media/")),
        ("src='media/", format!("src='{prefix}/media/")),
    ];
    let mut out = text.to_string();
    for (from, to) in pairs {
        out = out.replace(from, &to);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use crate::pandoc::{
        ImportKind, PandocFormat, detect_with, ensure_ext, export_args, import_args,
        rewrite_media_links, run_process, shell_quote, substitute_placeholders, tail,
    };

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pd-editor-pandoc-test-{}-{}-{n}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn pandoc_format_maps_ext_target_and_label() {
        let cases = [
            (PandocFormat::Docx, "docx", "docx", "Word"),
            (PandocFormat::Odt, "odt", "odt", "OpenOffice"),
            (PandocFormat::Epub, "epub", "epub", "EPUB"),
            (PandocFormat::Rtf, "rtf", "rtf", "RTF"),
            (PandocFormat::Latex, "tex", "latex", "LaTeX"),
        ];
        for (format, ext, target, display) in cases {
            assert_eq!(format.ext(), ext);
            assert_eq!(format.target(), target);
            assert_eq!(format.display(), display);
        }
        assert_eq!(PandocFormat::Latex.menu_label(), "LaTeX (.tex)");
        assert_eq!(PandocFormat::ALL.len(), 5);
    }

    #[test]
    fn export_args_pass_input_format_and_output() {
        let args = export_args(PandocFormat::Docx, Path::new("/tmp/out/报告.docx"));
        assert_eq!(
            args,
            vec![
                "-f".to_string(),
                "markdown+task_lists+autolink_bare_uris".to_string(),
                "-t".to_string(),
                "docx".to_string(),
                "-s".to_string(),
                "-o".to_string(),
                "/tmp/out/报告.docx".to_string(),
            ]
        );
        // LaTeX 的目标格式是 latex（.tex 文件），不是 pdf。
        assert_eq!(export_args(PandocFormat::Latex, Path::new("/o.tex"))[3], "latex");
        assert_eq!(export_args(PandocFormat::Latex, Path::new("/o.tex"))[4], "-s");
    }

    #[test]
    fn import_args_use_gfm_no_wrap_and_media() {
        let args = import_args(ImportKind::Docx, Path::new("/tmp/a.docx"), false);
        assert_eq!(
            args,
            vec![
                "-f".to_string(),
                "docx".to_string(),
                "-t".to_string(),
                "gfm".to_string(),
                "--wrap=none".to_string(),
                "/tmp/a.docx".to_string(),
            ]
        );
        let with_media = import_args(ImportKind::Html, Path::new("/b.html"), true);
        assert_eq!(with_media[5], "--extract-media=.");
        assert_eq!(with_media[6], "/b.html");
    }

    #[test]
    fn import_kind_from_extension() {
        assert_eq!(
            ImportKind::from_path(Path::new("/a/文档.DOCX")),
            Some(ImportKind::Docx)
        );
        assert_eq!(
            ImportKind::from_path(Path::new("/a/notes.tex")),
            Some(ImportKind::Latex)
        );
        assert_eq!(
            ImportKind::from_path(Path::new("/a/page.htm")),
            Some(ImportKind::Html)
        );
        assert_eq!(ImportKind::from_path(Path::new("/a/readme.md")), None);
        assert_eq!(ImportKind::from_path(Path::new("/a/noext")), None);
        assert_eq!(ImportKind::Opml.menu_label(), "OPML…");
        assert_eq!(ImportKind::Org.menu_label(), "Org-Mode (.org)…");
    }

    #[test]
    fn shell_quote_escapes_spaces_dollars_backticks_and_quotes() {
        assert_eq!(shell_quote("/a b/c.md"), "'/a b/c.md'");
        assert_eq!(shell_quote("it's.md"), "'it'\\''s.md'");
        assert_eq!(shell_quote("$HOME/`x`"), "'$HOME/`x`'");
        let quoted = shell_quote("/tmp/a b/文 '$x'.md");
        // 单引号转义：每个 `'` 变成 `'\''`，包裹在单引号里一切按字面处理。
        assert_eq!(quoted, "'/tmp/a b/文 '\\''$x'\\''.md'");
    }

    #[test]
    fn substitute_placeholders_replaces_all_three() {
        let command = "tr a-z A-Z < /dev/stdin > ${outputPath} # ${filename} in ${docDir}";
        let out = substitute_placeholders(
            command,
            Some(Path::new("/tmp/a b/out.txt")),
            "我的笔记",
            Some(Path::new("/tmp/doc's")),
        );
        assert_eq!(
            out,
            "tr a-z A-Z < /dev/stdin > '/tmp/a b/out.txt' # '我的笔记' in '/tmp/doc'\\''s'"
        );
        // 没有输出路径时保留占位符；docDir 缺省同样保留。
        let partial = substitute_placeholders("cp ${outputPath} ${docDir}", None, "n", None);
        assert_eq!(partial, "cp ${outputPath} ${docDir}");
        // 未知占位符原样保留。
        let unknown = substitute_placeholders("echo ${today}", Some(Path::new("/o")), "n", None);
        assert_eq!(unknown, "echo ${today}");
    }

    #[test]
    fn ensure_ext_appends_only_when_missing() {
        assert_eq!(
            ensure_ext(PathBuf::from("/tmp/报告"), "docx"),
            PathBuf::from("/tmp/报告.docx")
        );
        assert_eq!(
            ensure_ext(PathBuf::from("/tmp/报告.DOCX"), "docx"),
            PathBuf::from("/tmp/报告.DOCX")
        );
        assert_eq!(
            ensure_ext(PathBuf::from("/tmp/我的.笔记"), "docx"),
            PathBuf::from("/tmp/我的.笔记.docx")
        );
        assert_eq!(ensure_ext(PathBuf::from("/tmp/a"), ""), PathBuf::from("/tmp/a"));
        assert_eq!(
            ensure_ext(PathBuf::from("/tmp/a"), " .epub"),
            PathBuf::from("/tmp/a.epub")
        );
    }

    #[test]
    fn tail_keeps_the_end_and_marks_truncation() {
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("hello world", 5), "…world");
        assert_eq!(tail("中文内容很长需要截断", 4), "…需要截断");
        assert_eq!(tail("", 5), "");
    }

    #[test]
    fn rewrite_media_links_covers_markdown_and_html() {
        let text = "![图](media/image1.png) 与 ![图2](./media/image2.png)\n<img src=\"media/i.png\"> <img src='./media/j.png'>";
        let out = rewrite_media_links(text, "报告.assets");
        assert!(out.contains("](报告.assets/media/image1.png)"));
        assert!(out.contains("](报告.assets/media/image2.png)"));
        assert!(out.contains("src=\"报告.assets/media/i.png\""));
        assert!(out.contains("src='报告.assets/media/j.png'"));
        assert!(!out.contains("](media/"));
        // 无媒体引用时原样返回。
        assert_eq!(rewrite_media_links("普通 [链接](x.md)", "a.assets"), "普通 [链接](x.md)");
    }

    #[test]
    fn detect_with_skips_missing_and_unrunnable_candidates() {
        let dir = temp_dir("detect");
        // 不存在的候选被跳过；假 pandoc 能跑并返回版本。
        let fake = write_script(
            &dir,
            "pandoc",
            "echo 'pandoc 9.9 (fake)'; exit 0",
        );
        let broken = write_script(&dir, "broken", "exit 2");
        let info = detect_with(
            vec![PathBuf::from("/nonexistent/pandoc"), broken, fake.clone()],
            |path| {
            let out = run_process(
                &path.to_string_lossy(),
                &["--version".to_string()],
                None,
                None,
                std::time::Duration::from_secs(5),
            );
            if out.success() {
                Some(
                    String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_string(),
                )
            } else {
                None
            }
        },
        );
        assert_eq!(
            info,
            Some(crate::pandoc::PandocInfo {
                path: fake,
                version: "9.9".into(),
            })
        );
        // 全部失败 → None。
        assert_eq!(
            detect_with(vec![PathBuf::from("/nonexistent/pandoc")], |_| None),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_process_success_nonzero_and_timeout() {
        let dir = temp_dir("run");
        // 成功：stdin 收到了 Markdown。
        let sink = write_script(&dir, "sink", "cat > \"$1\"", );
        let out_path = dir.join("stdin-captured.md");
        let outcome = run_process(
            &sink.to_string_lossy(),
            &[out_path.to_string_lossy().into_owned()],
            None,
            Some("# 标题\n正文"),
            std::time::Duration::from_secs(10),
        );
        assert!(outcome.success(), "{outcome:?}");
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(
            std::fs::read_to_string(&out_path).unwrap(),
            "# 标题\n正文"
        );

        // 非零退出：stderr 被带回。
        let failing = write_script(&dir, "failing", "echo boom >&2; exit 2");
        let outcome = run_process(
            &failing.to_string_lossy(),
            &[],
            None,
            None,
            std::time::Duration::from_secs(10),
        );
        assert!(!outcome.success());
        assert_eq!(outcome.exit_code, Some(2));
        assert!(outcome.stderr.contains("boom"), "{outcome:?}");

        // 超时：进程被杀（不留残留），标记 timed_out。
        let start = Instant::now();
        let hanging = write_script(&dir, "hanging", "sleep 300");
        let outcome = run_process(
            &hanging.to_string_lossy(),
            &[],
            None,
            None,
            std::time::Duration::from_millis(400),
        );
        assert!(outcome.timed_out);
        assert!(outcome.exit_code.is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "超时应及时返回");

        // 大输出不塞管道（stdout > 1MB 也能完整读回）。
        let big = write_script(&dir, "big", "printf 'x%.0s' $(seq 1 200000)");
        let outcome = run_process(
            &big.to_string_lossy(),
            &[],
            None,
            None,
            std::time::Duration::from_secs(15),
        );
        assert!(outcome.success());
        assert!(outcome.stdout.len() >= 200_000, "len={}", outcome.stdout.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_import_media_relocates_and_rewrites() {
        let dir = temp_dir("media");
        let media_dir = dir.join("import-media");
        std::fs::create_dir_all(media_dir.join("media")).unwrap();
        std::fs::write(media_dir.join("media").join("image1.png"), b"png").unwrap();
        let save_dir = dir.join("save");
        std::fs::create_dir_all(&save_dir).unwrap();

        crate::pandoc::move_import_media(&media_dir, &save_dir, "报告").unwrap();
        assert!(save_dir.join("报告.assets").join("media").join("image1.png").exists());
        // 临时目录已清理。
        assert!(!media_dir.join("media").exists());

        let text = "![图](media/image1.png)";
        assert_eq!(
            rewrite_media_links(text, "报告.assets"),
            "![图](报告.assets/media/image1.png)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_command_runner_reports_stderr_tail_via_finish() {
        // 走 /bin/sh -c 的高层封装：失败路径把 stderr 末尾带回。
        let dir = temp_dir("custom");
        let command = "echo custom-boom >&2; exit 3";
        let err = crate::pandoc::run_custom_command(command, Some(&dir), "stdin").unwrap_err();
        assert!(err.contains("custom-boom"), "{err}");

        // 成功路径：stdin 传到了命令。
        let out_path = dir.join("out.txt");
        let command = format!("tr a-z A-Z > '{}'", out_path.display());
        crate::pandoc::run_custom_command(&command, Some(&dir), "hello").unwrap();
        assert_eq!(std::fs::read_to_string(&out_path).unwrap(), "HELLO");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
