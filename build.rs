//! 构建脚本：给 Windows exe 嵌入图标与版本信息资源。
//!
//! winresource 由 `[target.'cfg(target_os = "windows")'.build-dependencies]` 提供，
//! 仅当构建目标为 Windows 时可用；build script 按主机工具链编译，因此用
//! `#[cfg(windows)]`（主机判定）门控引用。本项目的 Windows 包全部在 Windows
//! 主机上构建（x64 runner 交叉 x86 / arm64，arm64 runner 原生），该组合恰好成立。

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        embed_windows_resources(target);
    }
}

/// Windows 主机：嵌入图标与版本资源。
#[cfg(windows)]
fn embed_windows_resources(_target: String) {
    // icon.ico 由 assets/icon/icon.png 派生（多尺寸 16–256）。
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon/icon.ico");
    res.set("FileDescription", "PdEditor");
    res.set("ProductName", "PdEditor");
    res.set("LegalCopyright", "Copyright 2026 96xiaopang");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    if let Err(err) = res.compile() {
        panic!("嵌入 Windows 资源失败: {err}");
    }
}

/// 非 Windows 主机：不嵌入（仅当未来在 macOS / Linux 上交叉构建 Windows 包时走到，
/// CI 中不存在该组合）。
#[cfg(not(windows))]
fn embed_windows_resources(target: String) {
    println!(
        "cargo:warning=Windows target {target} built on non-Windows host, icon/version resources skipped"
    );
}
