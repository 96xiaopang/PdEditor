# PdEditor

[![build](https://github.com/96xiaopang/PdEditor/actions/workflows/build.yml/badge.svg)](https://github.com/96xiaopang/PdEditor/actions/workflows/build.yml)

一个用 Rust + [gpui-kit](https://crates.io/crates/gpui-kit)（GPUI 之上的界面组件库）从零绘制的 Markdown 所见即所得编辑器：代码编辑器式的分栏布局（活动栏、侧边栏、标签页、编辑区、状态栏），所见即所得的写作体验，菜单与快捷键符合常见 Markdown 编辑器的使用习惯。macOS 上完整开发与测试；Windows / Linux 已能构建并启动（实验性，见「环境要求与运行」与「已知限制」）。

**亮点**

- **所见即所得，且无损**：隐藏 Markdown 语法标记、点击段落即得光标，编辑态与渲染态逐像素一致；底层是无损块模型，任何文档逐字节可拼回原文，未知或未闭合语法不会被吃掉。
- **代码编辑器式的分栏布局**：活动栏 + 可拖拽侧边栏（文件树 / 大纲 / 跨文件搜索）+ 标签页 + 编辑区 + 状态栏 + 自绘标题栏。
- **所见即所得编辑**：标题、列表与任务列表、引用（含嵌套）、代码高亮、表格原地编辑、`$$…$$` 公式块（MathJax 矢量渲染 + 实时预览）、`==高亮==`、行内格式快捷键。
- **亮暗主题与圆形扩散切换动画**，多窗口、会话恢复与崩溃快照。
- **导出齐全**：HTML / PDF / PNG 图片 / 打印，以及基于 pandoc 的 Word、OpenOffice、EPUB、RTF、LaTeX 导出与八种格式的导入，支持自定义导出命令。

## 截图

| | |
| --- | --- |
| ![主编辑界面（浅色）](docs/screenshots/main-light.png) | ![主编辑界面（深色）](docs/screenshots/main-dark.png) |
| ![表格原地编辑](docs/screenshots/table-editing.png) | ![大纲面板](docs/screenshots/outline.png) |
| ![公式块编辑态实时预览](docs/screenshots/math-editing.png) | ![跨文件搜索](docs/screenshots/search-files.png) |
| ![偏好设置](docs/screenshots/prefs-general.png) | |

## 下载与安装

从 [Releases](https://github.com/96xiaopang/PdEditor/releases) 页面下载对应平台的包。所有产物均为未签名包，首次运行会遇到系统提示，处理方式见下。

| 平台 | 包文件 | 系统要求 | 验证程度 |
| --- | --- | --- | --- |
| macOS Apple Silicon | `PdEditor-macOS-arm64.zip` | macOS 10.15+ | CI 构建 + 启动冒烟；macOS 完整测试（cargo test 全部通过） |
| macOS Intel | `PdEditor-macOS-x64.zip` | macOS 10.15+ | CI 构建 + 启动冒烟（Rosetta） |
| Windows x64 | `PdEditor-windows-x64.zip` | Windows 10+ | CI 构建 + 启动冒烟 |
| Windows x86（32 位） | `PdEditor-windows-x86.zip` | Windows 10+ | CI 构建 + 启动冒烟（x64 上经 WoW64 运行） |
| Windows ARM64 | `PdEditor-windows-arm64.zip` | Windows 11 ARM | 原生构建 + 启动冒烟 |
| Linux x64 | `PdEditor-linux-x64.tar.gz` | 需要 Vulkan | CI 构建 + 启动冒烟（xvfb + 软件 Vulkan） |
| Linux ARM64 | `PdEditor-linux-arm64.tar.gz` | 需要 Vulkan | CI 构建 + 启动冒烟 |
| Linux x86（32 位） | `PdEditor-linux-x86.tar.gz` | 需要 Vulkan | 实验性：CI 构建 + 架构核验（32 位启动冒烟视 CI 结果） |

**未签名包的首次运行**：

- **macOS**：zip 内是 `PdEditor.app`（带图标、版本信息与 `.md` / `.markdown` 文档关联），解压后拖入「应用程序」。首次打开需在 Finder 中**右键 → 打开**，或执行 `xattr -cr /Applications/PdEditor.app`。
- **Windows**：zip 内是单文件 `pd-editor.exe`（已嵌入图标与版本信息，只依赖系统自带 DLL）。SmartScreen 提示时选「更多信息 → 仍要运行」。
- **Linux**：tar.gz 内含 `pd-editor`、`PdEditor.desktop`、`icons/hicolor` 图标与安装说明 `INSTALL.md`；按说明把文件放到 `~/.local/bin`、`~/.local/share/applications` 与 `~/.local/share/icons`。运行依赖 Vulkan（没有显卡驱动时装 mesa 的软件渲染 `lavapipe`，如 `mesa-vulkan-drivers`）；文件对话框依赖 `xdg-desktop-portal`。

从源码构建的方式见下面的「环境要求与运行」。

## 功能特性

### 编辑

- **Markdown 所见即所得**：语法标记隐藏、点击段落即得光标；同一时刻只有一个活动块可编辑，除光标外与渲染态逐像素一致。输入法组词期间不写回模型，上屏后整次组词为一个撤销事务。
- **块级结构**：一至六级标题（`⌘1`–`⌘6`、`⌘=`/`⌘-` 升降级）、段落、有序/无序/任务列表（缩进、互转、勾选框点击）、引用（多段落与嵌套结构拆成可独立编辑的子块）、围栏与缩进代码块（syntect 高亮）、HTML 块、水平分割线、YAML Front Matter。
- **行内样式**：粗体 `⌘B`、斜体 `⌘I`、删除线 `` ⌃⇧` ``、行内代码 `` ⌃` ``、超链接 `⌘K`、清除样式 `⌘\`；无选区时切换"待输入样式"。`==高亮==` 由格式菜单切换。链接按光标位置自动展开/收起为 `[文字](url)` 源码，`⌘`+点击打开。
- **图片**：插入图片菜单或剪贴板粘贴，保存目录可配置（默认文档目录下 `assets/`），Markdown 写相对路径；本地图片按内容列宽等比缩放。
- **公式块 `$$…$$`**：MathJax 3（随程序嵌入）在离屏 WebView 里把 TeX 转成自包含 SVG，矢量绘制、清晰且随缩放重排；点击进入编辑态，源码与实时预览上下排列；导出 HTML/PDF/图片自动内联。行内公式 `$…$` 的内容按普通文字显示（见已知限制）。
- **结构按键**：Enter 拆段/续列表/退出列表，Shift+Enter 块内硬换行，Backspace 块首降级/合并，Tab/Shift+Tab 列表缩进与表格跳格，方向键跨块导航并保持水平位置。
- **撤销/重做**：文档级快照栈（上限 200 步），连续打字 1 秒内合并为一步，结构操作单步撤销。
- **源码模式**：`⌘/`（`⌘E` 别名）在所见即所得与源码模式间切换，双向同步。
- **纯文本与代码**：非 Markdown 文件用行号编辑器 + syntect 语法高亮（约 200 种语言），状态栏显示语言与行列。
- **专注模式 `F8`**（非活动块变暗）与**打字机模式 `F9`**（光标行保持在视口约 45% 高度处）。

### 表格

- 单元格原地编辑：列宽按内容自适应（总宽超出时横向滚动），列对齐按 `---`/`:` 语法生效，单行居中/靠右的活动格与渲染态逐像素一致。
- 键盘：`Tab`/`⇧Tab` 下一格/上一格（末格追加行）、`Enter` 下一行同列、`⇧Enter` 格内换行（写 `<br>`）、方向键跨格跨行、`Esc` 跳出表格；格内 `|` 自动转义。
- 浮动工具栏：网格选择器调整行列、左/中/右对齐；单元格右键菜单可插入/删除行列、对齐、删除表格——所有操作都是一次撤销事务。
- 查找替换覆盖表格内容，当前匹配激活所在格。

### 查找与导航

- **查找与替换** `⌘F`（`⌥⌘F` 展开替换行）：所见即所得下按各块可见文字匹配，当前匹配激活所在块并滚动到可见，渲染态与编辑态都有高亮；`Aa` 区分大小写，`⌘G`/`⇧⌘G` 循环跳转，全部替换一次撤销。
- **跨文件搜索** `⇧⌘F`：侧边栏搜索面板，支持区分大小写、全词匹配、正则；结果按文件分组、匹配处高亮、行号导航；搜索在后台线程执行（防抖、可取消），点击结果直接定位到对应块/行。
- **大纲面板** `⌃⌘1`：从文档实时派生标题树，当前光标所在章节高亮，点击跳转。
- **快速打开** `⇧⌘O`：工作区文件名子序列模糊匹配。

### 文件与工作区

- **资源管理器**：目录懒加载 + 虚拟列表；文件监听在外部变更后刷新，未修改的已打开文档静默重载（有修改只提示、不覆盖）；行内新建/重命名（`F2`）、右键菜单（在文件管理器中显示、用默认应用打开、复制路径、移到废纸篓 `⌘⌫` 等）。
- **标签页**：下划线式标签、未保存圆点、`⇧⌘[`/`⇧⌘]` 循环切换、右键关闭其他/右侧标签；溢出时等比压缩再横向滚动。
- **多窗口**：`⇧⌘N` 新建（继承当前文件夹）、`⇧⌘W` 关闭窗口；原生菜单栏跟随焦点窗口；"窗口"菜单列出全部窗口。
- **会话恢复与崩溃快照**：正常退出记录全部窗口的标签与布局，下次启动恢复；异常退出时依靠每 20 秒一次的未保存内容快照弹出恢复对话框。快照 7 天后自动清理。
- **其他**：最近文件（20 条）、拖放打开、命令行参数打开文件/文件夹、LF/CRLF 按原文件保留、拒绝二进制与超过 20 MB 的文件、删除只移入系统废纸篓。

### 导出与打印

- **导出 HTML**：内嵌与当前主题一致的 CSS，公式以内联 SVG 写入。
- **导出 PDF** / **导出图片** / **打印** `⌘P`：WebKit 离屏渲染 + A4 分页；图片按 2 倍像素输出，超过单张上限自动分页成多张。
- **基于 pandoc 的导入导出**（可选安装 pandoc）：导出 Word (.docx)、OpenOffice (.odt)、EPUB、RTF、LaTeX；导入 Word、OpenOffice、HTML、EPUB、LaTeX、reStructuredText、OPML、Org-Mode、Textile，容器格式自动提取媒体并在首次另存为时搬迁到 `<文档名>.assets/`。
- **自定义导出命令**：在偏好设置里配置 `{ name, ext, command }` 列表，支持 `${outputPath}`、`${filename}`、`${docDir}` 占位符，通过 `/bin/sh -c` 执行，120 秒超时并按进程组清理。
- **复制为**：纯文本 / Markdown / HTML 代码（`⇧⌘C` 等），作用于选区或全文。

### 外观与偏好

- **亮/暗主题**：`⌥⇧⌘T` 或活动栏按钮切换，以触发按钮为圆心的圆形扩散/收缩动画（系统开启"减弱动态效果"时直接切换）。
- **偏好设置** `⌘,` 或点击活动栏底部的设置按钮：窗口内浮层，分 通用 / 图片 / 导出 / 快捷键 / 关于 五页；主题、编辑器缩放、启动恢复、启动侧边栏、最近文件、图片目录、pandoc 状态与自定义导出命令都在这里改，改动立即写入 settings.json。
- **编辑器缩放**：`⇧⌘=` / `⇧⌘-` / `⇧⌘0`，0.8–2.0，持久化。
- **状态栏**：工作区名、字数（点击弹出字数统计面板：字符数、行数、段落数、预计阅读时间）、行列、语言、视图模式。

## 环境要求与运行

- macOS：完整开发与测试（Apple Silicon 上开发，Intel 包经 Rosetta 启动验证）。
- Windows x64 / x86 / ARM64、Linux x64 / ARM64：实验性——CI 上已完成构建与启动冒烟验证（GitHub Actions，含窗口启动；Windows ARM64 为原生 runner），日常使用未在真机长期验证。
- Linux x86（32 位）：实验性，在 Debian 容器里交叉构建（Ubuntu 24.04 不提供 i386 开发包），验证程度见上表。
- Rust 1.100 或更高（edition 2024；开发环境为 rustc 1.100.1）。

Linux 构建需要的系统库见 `.github/workflows/build.yml`（fontconfig / freetype / wayland / xkbcommon / ALSA 等）；运行时依赖 fontconfig、Vulkan 驱动（或 mesa 软件渲染）、文件对话框依赖 xdg-desktop-portal。Windows 产物为单个 `pd-editor.exe`（内嵌图标与版本资源），只依赖系统自带 DLL。应用图标源文件在 `assets/icon/`（`icon.png` 1024×1024，`icon.ico` 与各尺寸 PNG 由脚本从源图派生）。

```sh
cargo run                              # 开发运行
cargo run -- /path/to/file-or-folder   # 打开文件（以其所在目录为工作区根）或文件夹
cargo build --release                  # 发布构建，产物在 target/release/pd-editor
cargo test                             # 单元测试与回归测试
```

首次构建需要编译 GPUI 及其依赖，约 2~3 分钟。`Cargo.toml` 里的 `[profile.dev]` 已为自身代码与 GPUI 依赖分别调整优化等级，避免 debug 构建界面卡顿。

**pandoc（可选）**：pandoc 导出、导入与自定义导出命令需要系统安装 pandoc（macOS `brew install pandoc`，Windows / Linux 从官网或包管理器安装）。未安装时菜单仍可点击，会弹说明对话框；程序按 `PD_EDITOR_PANDOC` 环境变量 → `PATH` → 各平台常见安装位置（macOS Homebrew、Windows `%PROGRAMFILES%` 与 `%LOCALAPPDATA%` 下的 `Pandoc\`、Linux `/usr/local/bin` 与 `~/.local/bin` 等）→ 登录 shell `PATH`（仅类 Unix）的顺序探测。

## 快捷键

macOS 下使用 `⌘`；与 `src/main.rs::bind_keys` 一致（非 macOS 平台对应 `Ctrl` 系列）。

| 快捷键 | 作用 | 上下文 |
| --- | --- | --- |
| `⇧⌘N` | 新建窗口 | 全局 |
| `⌘N` | 新建未命名 Markdown 文档 | 全局 |
| `⌘O` / `⌥⇧⌘O` | 打开文件… / 打开文件夹… | 全局 |
| `⇧⌘O` | 快速打开… | 全局 |
| `⌘S` / `⌥⇧⌘S` / `⌥⌘S` | 保存 / 另存为… / 保存全部 | 全局 |
| `⌘W` / `⇧⌘W` / `⌥⌘W` | 关闭标签 / 关闭窗口 / 全部关闭 | 全局 |
| `⌘P` | 打印… | 全局 |
| `⌘Q` | 退出（逐个确认未保存文档） | 全局 |
| `⌘,` | 偏好设置（再按一次关闭） | 全局 |
| `⇧⌘L` | 显示/隐藏侧边栏 | 全局 |
| `⌃⌘1` / `⌃⌘3` | 大纲 / 文件树面板 | 全局 |
| `⇧⌘F` | 跨文件搜索 | 全局 |
| `⌘F` / `⌥⌘F` | 查找 / 查找并展开替换行 | 有文档 |
| `⌘G` / `⇧⌘G` | 下一个 / 上一个匹配 | 有文档 |
| `⌘/`（`⌘E` 别名） | 切换所见即所得 / 源码模式 | Markdown 文档 |
| `⇧⌘[` / `⇧⌘]`（或 `⌃←`/`⌃→`） | 上一个 / 下一个标签页 | 全局 |
| `⌥⇧⌘T` | 切换亮/暗主题 | 全局 |
| `F8` / `F9` | 专注模式 / 打字机模式 | 全局 |
| `⌃⌘F` | 切换全屏 | 全局 |
| `⇧⌘=` / `⇧⌘-` / `⇧⌘0` | 编辑器放大 / 缩小 / 实际大小 | 有文档 |
| `⌘Z` / `⇧⌘Z` | 撤销 / 重做 | 全局 |
| `⌘X` / `⌘C` / `⌘V` / `⌘A` | 剪切 / 复制 / 粘贴 / 全选 | 编辑器 |
| `⇧⌘C` / `⌃⇧⌘C` | 复制为 Markdown / 复制为 HTML 代码 | 编辑器聚焦 |
| `⌘B` / `⌘I` | 粗体 / 斜体 | 编辑器聚焦 |
| `` ⌃⇧` `` / `` ⌃` `` | 删除线 / 行内代码 | 编辑器聚焦 |
| `⌘K` / `⌘\` | 插入/切换链接 / 清除行内样式 | 编辑器聚焦 |
| `⌘0`–`⌘6` | 段落 / 一至六级标题 | Markdown 所见即所得 |
| `⌘=` / `⌘-` | 提升 / 降低标题级别 | Markdown 所见即所得 |
| `⌥⌘C` / `⌥⌘Q` | 代码块切换 / 引用切换 | Markdown 活动块 |
| `⌥⌘O` / `⌥⌘U` / `⌥⌘X` | 有序 / 无序 / 任务列表切换 | Markdown 活动块 |
| `⌥⌘B` | 公式块切换（段落↔`$$…$$`） | Markdown 活动块 |
| `⌥⌘-` | 插入水平分割线 | Markdown 活动块 |
| `Enter` / `⇧Enter` | 块拆分、新列表项 / 块内硬换行 | Markdown 活动块 |
| `Backspace` | 块首：标题降级、列表降级、合并空块 | Markdown 活动块 |
| `Tab` / `⇧Tab` | 列表缩进；表格下一格/上一格 | 列表项 / 表格格 |
| `F2` / `⌘⌫` / `Enter` | 重命名 / 删除（废纸篓）/ 打开 | 资源管理器 |

部分菜单项（如 导出 HTML、在文件管理器中显示、选中段落等）没有默认快捷键，从菜单触发。

## 设置

设置持久化到系统数据目录下的 `PdEditor/settings.json`（macOS 为 `~/Library/Application Support/PdEditor/`，Windows 为 `%APPDATA%\PdEditor\`，Linux 为 `~/.local/share/PdEditor/`；可用环境变量 `PD_EDITOR_SETTINGS_DIR` 重定向）。文件损坏时自动改名为 `settings.json.bak` 再回退默认值。同一目录还存放会话文件 `session.json`、崩溃快照目录 `snapshots/` 与导入媒体临时目录 `import-media/`。

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `theme` | string | `"light"` | 主题，`"light"` 或 `"dark"` |
| `sidebar_width` | number | `264` | 侧边栏宽度（200–440，越界回退默认） |
| `sidebar_visible` | bool | `true` | 启动时侧边栏是否可见 |
| `sidebar_panel` | string | `"files"` | 侧边栏面板：`"files"` / `"outline"` / `"search"` |
| `window` | object \| null | `null` | 窗口矩形（x/y/width/height/maximized），无会话时作为首个窗口的初始位置 |
| `recent_files` | string[] | `[]` | 最近打开的文件，最新在前，上限 20 |
| `editor_zoom` | number | `1.0` | 编辑器缩放系数（0.8–2.0） |
| `restore_session` | bool | `true` | 启动时是否恢复上次会话；带路径参数启动时始终不恢复 |
| `image_folder` | string \| null | `null` | 图片保存目录模板（即默认 `assets/`），相对文档所在目录，支持 `${filename}` 与 `${date}` 变量 |
| `custom_exports` | array | `[]` | 自定义导出命令，每项 `{ name, ext, command }`，上限 20；解析容错，损坏项跳过 |

偏好设置 `⌘,` 里可以改：主题、编辑器缩放、启动恢复开关、启动侧边栏开关、最近文件管理、图片目录（带合法性校验与实时预览）、pandoc 状态与重新检测、自定义导出命令列表；侧边栏面板与宽度由界面操作自动持久化。

## 已知限制

- 引用块内大多数结构（多段落、列表、标题、代码块、表格、嵌套引用）已可独立编辑，但带惰性续行的引用、`>>` 紧连嵌套、引用里的图片与 HTML 块等形态仍按单块处理；引用里的表格不支持单元格原地编辑。
- 图片与 HTML 块激活时以等宽源码形式编辑；远程图片不下载，仅显示为链接。
- 表格多行的居中/靠右活动格编辑器仍左对齐（编辑器组件不支持格内文本对齐，单行格已逐像素对齐）。
- 行内公式 `$x$` 的内容按普通文字排版显示（可编辑），无独立公式样式；TeX 内容含 `$` 的公式块无法被 Markdown 解析器识别，按普通段落无损保留。
- 行内样式操作在字面标记字符上按转义写出；"以标点结尾的强调后接文字"受 CommonMark 分词规则限制，可能按字面渲染标记。
- 跨文件搜索按行扫描：跨行正则不会命中；打字机模式的行定位按逻辑行近似。
- 会话恢复不包含滚动位置与所见即所得模式下的光标位置；工作区根目录不在会话里，重启后需重新打开文件夹（标签里的文档会从磁盘路径恢复）。
- 平台差异：导出 PDF / 图片、打印与公式渲染（MathJax + WebKit）目前仅在 macOS 上提供，Windows / Linux 上对应菜单项置灰，公式块按源码显示；Windows / Linux 的标题栏为自绘窗口按钮（最小化 / 最大化还原 / 关闭），菜单显示在标题栏内（macOS 为系统菜单栏与红绿灯）。
- pandoc 导入导出依赖系统安装的 pandoc；未命名文档（无目录）导出时相对路径的本地图片无法解析。
- 同一文档被两个窗口同时打开时，崩溃快照按路径去重，两窗口的未保存内容后写者胜出。
- ⌘P 打印面板的"取消"与个别失败在系统 API 上无法区分，一律按取消处理。
- 代码块语言选择器等能力尚未实现。

## 技术栈与项目结构

主要依赖（完整列表见 `Cargo.toml` / `Cargo.lock`）：

| 依赖 | 用途 | 许可证 |
| --- | --- | --- |
| [gpui-kit](https://crates.io/crates/gpui-kit) 1.0 | GPUI 之上的界面组件库（编辑器、列表、菜单、主题、driver 自动化） | Apache-2.0 |
| pulldown-cmark | Markdown 解析（CommonMark + GFM 扩展） | MIT |
| syntect + two-face | 代码语法高亮（定义与配色集） | MIT；MIT OR Apache-2.0 |
| image | 粘贴/插入图片的解码 | MIT OR Apache-2.0 |
| notify | 工作区文件监听 | CC0-1.0 |
| trash | 删除移入系统废纸篓 | MIT |
| regex | 跨文件搜索的正则引擎 | MIT OR Apache-2.0 |
| serde / serde_json | 设置与会话的序列化 | MIT OR Apache-2.0 |
| dirs | 系统数据目录定位 | MIT OR Apache-2.0 |
| objc2 系列 | 导出 PDF/图片/打印与公式渲染的 macOS 框架绑定（AppKit / WebKit / Foundation） | MIT；Zlib OR Apache-2.0 OR MIT |
| log / env_logger、async-channel、unicode-width | 日志、异步通道、CJK 宽度计算 | MIT OR Apache-2.0；Apache-2.0 OR MIT；MIT OR Apache-2.0 |

`src/` 结构一览（详见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)）：

```
src/
  main.rs           应用入口：命令行解析、菜单与快捷键注册
  app.rs            Workbench 根视图：动作处理、文件读写、对话框、多窗口与退出编排
  menus.rs          右键菜单与原生菜单栏条目（纯函数，可单元测试）
  document.rs       打开文档模型、编码与大小检查、语言识别、字数统计
  settings.rs       settings.json 读写与校验
  session.rs        会话恢复（v2 多窗口格式）与崩溃快照
  state.rs          应用级共享状态（gpui Global）：设置、窗口注册表、快照索引
  workspace.rs      资源管理器状态（目录懒加载、行内命名）
  quick_open.rs     快速打开：索引与模糊匹配
  search.rs         跨文件搜索：匹配器、扫描与定位回退
  pandoc.rs         pandoc 探测、导入导出与自定义命令的子进程管理
  images.rs         图片目录模板变量替换
  prefs.rs          偏好设置面板
  export/           导出 HTML / PDF / 图片（pdf.rs、image.rs）
  editor/           编辑器接缝与所见即所得视图（markdown_view.rs）
  markdown/         无损块模型、隐藏标记引擎、渲染、表格、公式、高亮、保真回归
  shell/            自绘界面：标题栏、活动栏、侧边栏、标签栏、状态栏
  theme/            亮暗调色板与圆形扩散切换动画
assets/mathjax/     MathJax 3（tex-svg.js）及其 LICENSE，编译期嵌入
```

## 第三方组件与许可证

- [MathJax](https://www.mathjax.org/) 3（`assets/mathjax/tex-svg.js`）：Apache-2.0，源码树内附 [LICENSE](assets/mathjax/LICENSE)。公式以自包含 SVG 渲染，不依赖网络。
- 其余第三方 crate 的许可证见上表（均已在其 crate 元数据中确认）；传递依赖以各自 `Cargo.toml` 为准，可用 `cargo tree` 查看。

## 开发与测试

```sh
cargo test    # 单元测试 + Markdown 引擎保真回归 + 模糊测试
```

测试覆盖：块模型逐字节往返、语料回归（内置刁钻语料，可选加载 CommonMark 规范示例与 GFM 示例）、逐位置插入/删除模糊、表格与行内样式操作不变量等。开发环境变量、driver 自动化与架构说明见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

## 许可证

本项目代码以 [PolyForm Noncommercial License 1.0.0](LICENSE) 授权，`Copyright 2026 96xiaopang`。要点摘要（以 [LICENSE](LICENSE) 英文原文为准）：

- **允许**：任何非商业目的的使用——个人学习、研究、娱乐、爱好项目等（见许可证 Personal Uses 一节），以及慈善组织、教育机构、公共科研、公共安全或卫生、环保组织、政府机构等的使用（见 Noncommercial Organizations 一节）；许可证同时授权在非商业目的下对软件的修改、新作品与再分发（Changes and New Works / Distribution License）。
- **不允许**：商业目的的使用不在授权范围内；如需商业授权，请通过 GitHub 联系仓库所有者另行书面约定。
- **义务**：分发时须保证获得副本的人同样取得许可证条款（或其 URL）。
- 第三方组件（MathJax 及各依赖 crate）仍按它们各自的许可证分发。
- 该许可证不属于 OSI 定义的开源许可证；准确的说法是**源码可用（source available）**。
