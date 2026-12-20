# 开发文档

本文面向想读代码或参与开发的开发者，记录 PdEditor 的架构要点、调试环境变量、driver 自动化与测试组成。

## 架构要点

### 无损块模型（`src/markdown/model.rs`）

Markdown 文档解析成块序列 `MarkdownText`，每个块保存自己在原文中的范围（`gap` + `source`），渲染所需的中间产物挂在块上。`to_text()` 把全部块按原始偏移拼回，**逐字节等于原文件**——未知或未闭合语法保留为可见块，不会被丢弃或改写。这是全部编辑操作的安全网：任何事务先保证 roundtrip 无损。

### 隐藏标记引擎（`src/markdown/inline_doc.rs`）

所见即所得的核心：`InlineDoc` 把一个正文类块的**可见文字**与**隐藏的语法标记**分开建模（`plain` + 每个 Mark 记录原文中的范围）。编辑框里只装 `plain`，用户打字产生最小 diff（`diff_plain`），经 `apply_plain_edit` 还原回带标记的块源码再写回模型。`restyle` / `clear_styles` / `wrap_link` 等行内格式命令作用在同一层；`==高亮==` 与行内公式 `$…$` 由解析后的后处理扫描配对（pulldown-cmark 本身不解析它们），并做配对稳定化：上下文变化可能新配对的分隔符会被保护性转义，保证可见文字不丢。

### 活动块编辑管线（`src/editor/markdown_view.rs`）

同一时刻只有一个"活动块"使用共享的编辑器组件，其余块保持只读渲染。激活 = 把该块的 `InlineDoc.plain` 装进编辑器（字体、行高、换行宽度与渲染态一致，因此除光标外逐像素一致）；编辑 = 文本变化翻译为块源码事务；回写 = 仅当翻译结果的可见文字与编辑框不一致时（例如刚闭合 `**` 或链接）才更新编辑框文本并映射光标，普通打字不重置输入框。IME 组词期间（`is_composing`）不写回模型，上屏后整次组词为一个事务。长文档逐键编辑只更新活动块所在管线，耗时不随文档块数增长。

### 表格原地编辑（`src/markdown/table.rs`）

表格块激活某格即在该格内原地编辑（同一个共享编辑器）。列宽按各格单行文字实测宽度自适应；`Tab`/`Enter`/方向键在格间移动；格内换行写 `<br>`，`|` 自动转义；`parse → to_source → parse` 幂等。行列操作与对齐切换都是一次撤销事务。

### 公式渲染（`src/markdown/math.rs`）

MathJax 3（`tex-svg.js` 编译期嵌入，见 `assets/mathjax/`）在常驻的离屏 WebView 里把 TeX 转成自包含 SVG（字体以矢量路径内嵌），gpui 以矢量方式绘制——清晰、随编辑器缩放矢量重排、颜色跟随主题。转换异步排队，结果按（TeX、显示模式、字号）缓存（上限 128 条）；TeX 编译错误显示源码并标注；引擎不可用时按源码显示，不崩溃。

### 多窗口与应用状态（`src/state.rs`、`src/app.rs`）

每个窗口一棵 `Workbench` 根视图（标签、侧边栏、查找条等都是窗口局部状态）；全局共享状态集中在 `AppState`（gpui `Global`）：设置、崩溃快照索引、窗口注册表、未命名文档计数、pandoc 探测缓存、退出流程队列。macOS 原生菜单栏是应用级的，`Workbench` 在窗口激活变化时按焦点窗口的状态重建菜单。主题切换的圆形扩散动画只在触发窗口发生。

### 命令面板（`src/command_palette.rs`）

`⇧⌘P` 的浮层。命令列表与原生菜单**同一份数据**：`menus::native_menus()` 展开（含子菜单路径与启用状态，disabled 条目不出现），mac 另补应用菜单条目，再加一条不在菜单里的内置命令「切换亮暗主题」。执行 = 关闭面板后用 `window.dispatch_action` 派发与菜单项相同的动作实例（`boxed_native_action` 与 `native_action_menu_item` 一一对应，改动菜单动作时两处要同步）。打开期间按键由面板拦截器仲裁：只放行输入框编辑按键，其余（`⌘1`、`F8`、`⌘P`…）全部吞掉。匹配按「前缀 > 词边界 > 子序列」排序，同级里最近使用过的排最前（`settings.json` 的 `recent_commands`，上限 20）。**新增菜单命令时**在 `command_palette.rs::keywords_for` 里补关键词（中英文手册词，如"主题 深色 浅色 dark light"），否则命令只能按名称与菜单路径搜到；快捷键文案沿用 `prefs::action_shortcut`。

### 自动保存（`src/auto_save.rs`）

默认关闭。两个触发点：① 停止输入 `auto_save_delay_ms` 毫秒（编辑事件里 `note_doc_edited` 记录每文档最后修改时间并排程延迟检查，到点收集已超时且有路径的脏文档）；② 窗口失焦 / 应用失活（挂在既有失焦快照钩子上，`auto_save_on_blur` 开启时生效；测试钩子 `⌃⌥⇧Q` 直接调用同一处理函数）。两条路径都先在后台线程做可写检测与外部修改冲突检测（磁盘内容 ≠ 保存态内容即冲突，口径与既有外部修改处理一致），通过后才走现有保存流程 `write_doc`。规则：未命名文档绝不保存也不弹另存为；只读 / 文件消失跳过并每文档只提示一次；冲突静默跳过、保持未保存状态。

### 会话与崩溃快照（`src/session.rs`）

`session.json`（v2 多窗口格式，兼容读 v1）记录每个窗口的矩形、标签顺序、活动标签、查看模式与侧边栏面板；正常退出写 `clean: true`，运行期间任何窗口状态变化都会整体重写。崩溃快照：每个有未保存修改的文档每 20 秒原子写入 `snapshots/`（全局一个定时器），`snapshots/index.json` 记录哈希；启动时若上次非正常退出且存在与保存态不同的快照，弹恢复对话框。快照 7 天后清理。

## 调试环境变量

### 正常功能可用的变量

| 变量 | 作用 |
| --- | --- |
| `PD_EDITOR_SETTINGS_DIR=<目录>` | 把设置、会话与快照放到指定目录（多实例隔离） |
| `PD_EDITOR_THEME=dark\|light` | 覆盖启动主题（优先于设置文件） |
| `PD_EDITOR_THEME_TRANSITION_MS=<毫秒>` | 覆盖主题切换动画时长（默认 700ms） |
| `PD_EDITOR_PANDOC=<路径>` | pandoc 探测的第一候选（缺省按 PATH → Homebrew 常见位置 → 登录 shell PATH 探测） |
| `RUST_LOG=info` / `RUST_LOG=pd_editor=debug` | 主题动画、Markdown 解析/编辑/渲染帧耗时等诊断日志（默认过滤级别 `warn`） |

### 仅 debug 构建的测试钩子

以下变量只作用于 debug 构建（release 构建忽略），用于跳过系统面板、让自动化可以端到端验证导出/导入路径。多数与 `PD_EDITOR_TEST_HOOKS=1` 提供的 `⌃⌥⇧` 系列临时按键配套。

| 变量 | 作用 |
| --- | --- |
| `PD_EDITOR_TEST_HOOKS=1` | 给无快捷键的菜单动作临时绑定 `⌃⌥⇧` 组合键 |
| `PD_EDITOR_TEST_EXPORT_PATH=<文件>` | 导出 HTML 直接写到指定路径（跳过保存面板） |
| `PD_EDITOR_TEST_EXPORT_PDF=<文件>` | 导出 PDF 直接写到指定路径（测试钩子按键 `⌃⌥⇧W`） |
| `PD_EDITOR_TEST_PRINT_PATH=<文件>` | 打印不显示面板、落盘到指定路径（`⌃⌥⇧S`） |
| `PD_EDITOR_TEST_EXPORT_IMAGE_PATH=<文件>` | 导出图片直接写到指定路径（`⌃⌥⇧T`） |
| `PD_EDITOR_TEST_EXPORT_PANDOC=<文件>` + `PD_EDITOR_TEST_EXPORT_PANDOC_FORMAT=<格式>` | pandoc 导出直接写到指定路径（`⌃⌥⇧O`） |
| `PD_EDITOR_TEST_CUSTOM_EXPORT_PATH=<文件>` + `PD_EDITOR_TEST_CUSTOM_EXPORT_INDEX=<序号>` | 自定义导出命令直接执行第 N 条并写盘（`⌃⌥⇧X`） |
| `PD_EDITOR_TEST_IMPORT_PATH=<文件>` | 直接导入指定文件，按扩展名推断格式（`⌃⌥⇧C`） |
| `PD_EDITOR_TEST_SAVE_AS_PATH=<文件>` | 另存为跳到指定路径（验证导入媒体的首次另存为搬迁） |
| `PD_EDITOR_TEST_EXPORT_TIMEOUT_SECS=<秒>` | 缩短 pandoc 导出/导入/自定义命令的 120 秒超时 |
| `PD_EDITOR_TEST_NO_PANDOC=1` | 强制当作未安装 pandoc |
| `PD_EDITOR_TEST_MOVE_TARGET=<目录>` | "移到…"跳过系统文件夹选择面板 |
| `PD_EDITOR_TEST_RECENT=<文件>` / `PD_EDITOR_TEST_ACTIVATE_ID=<id>` | 绑定最近文件 / 窗口文档数据动作（需 TEST_HOOKS） |
| （TEST_HOOKS 下无变量） | `⌃⌥⇧0` 焦点循环到下一个窗口、`⌃⌥⇧1` 公式块、`⌃⌥⇧Q` 触发「失焦自动保存」同一处理函数 |

### gpui-kit driver（仅 debug 构建）

设置 `GPUI_KIT_DRIVER=socket:<路径>`（或 `stdin`）启用 gpui-kit 的自动化 driver；`GPUI_KIT_DRIVER_FOREGROUND=1` 让窗口可激活（验证菜单跟随焦点等真窗口行为）；`GPUI_KIT_DRIVER_SIZE=<宽>x<高>` 固定新窗口尺寸。release 构建会忽略 `GPUI_KIT_DRIVER`。

连接 socket 后按行发送命令，常用命令：

```
windows                  # 列出窗口（id/标题/尺寸）
target <窗口>            # 切换后续命令作用的窗口
click 640 400            # 按坐标点击；或 click id:xxx / label:xxx / role:xxx
type 文本                # 输入文本
key cmd-shift-f          # 发送按键（如 cmd-alt-shift-t）
scroll 640 400 0 -600    # 在坐标处滚动（dy 负值向上、正值向下）
screenshot /path/x.png   # 截取应用窗口（不含桌面）
resize 1280 800          # 调整窗口大小
quit                     # 退出应用
```

一个典型的隔离截图会话见下一节「后台测试模式」：窗口不上屏、不抢前台，`click`/`key`/`screenshot` 全部走 driver。仓库内没有强制依赖这些脚本；任何语言按上述行协议读写 socket 即可。

### 后台测试模式（零打扰 GUI 验证，仅 debug 构建）

设置 `PD_EDITOR_TEST_BG=1`（**必须同时设置 `PD_EDITOR_SETTINGS_DIR`**，否则拒绝进入后台模式）后，应用以对使用者零打扰的方式运行，专供自动化 GUI 验证：

- **不抢前台**：激活策略收紧为辅助型并进一步设为 Prohibited（无 Dock 图标、不进 ⌘Tab、`cx.activate` / `window.activate_window` 都不会夺取前台或键盘焦点）；所有窗口以 `focus: false` + `show: false` 创建，从不排序上屏。
- **窗口在所有屏幕之外**：根据全部显示器 frame 的并集（读 `NSScreen`，因 gpui 的 `PlatformDisplay::bounds()` 会丢掉显示器原点）把窗口放在并集左侧之外；跳过 `clamp_to_screen` 与级联拉回。
- **不写窗口位置**：会话（`session.json`）与设置（`settings.json`）里一律不记录窗口矩形，屏幕外坐标绝不落盘。
- **剪贴板隔离**：`PD_EDITOR_TEST_CLIPBOARD_PATH=<文件>` 时，所有复制（复制为 Markdown / HTML / 纯文本、⌘C、资源管理器复制路径）写入该文件，所有粘贴（⌘V、图片粘贴 `⌃⌥⇧V`）从该文件读——图片粘贴读同目录下同名 `.png`；未设置该变量时复制 / 粘贴直接丢弃并记日志，系统剪贴板零接触。
- **废纸篓隔离**：`PD_EDITOR_TEST_TRASH_DIR=<目录>` 时，「删除…」改为移入该目录；未设置时删除不可用（文件菜单「删除…」置灰，动作路径报错通知）。
- **输入与截图**：全部经 gpui-kit driver 完成——事件在应用内部注入事件循环（`window.dispatch_event`），截图用 `render_to_image` 离屏渲染；`GPUI_KIT_DRIVER_SIZE` 在后台模式下**不要设置**（driver 会把窗口改到主屏居中）。

窗口未上屏（未激活）时 gpui 不绘制光标与选中高亮，验证断言需以状态为准（状态栏行列、磁盘内容、driver 查询），而不是截图里的光标像素。

验证脚本的公共库与采样器放在本地开发目录（`/tmp/pd-editor-dev/lib/`）：`bg.py`（后台启动、driver 命令封装、退出必 kill）、`monitor.py`（0.5s 采样前台应用 / CGWindowList / 剪贴板 / 废纸篓，证明零打扰）、`guard.py`（扫描脚本里禁止的系统级操作）。一个最小示例：

```python
import sys; sys.path.insert(0, '/tmp/pd-editor-dev/lib')
from bg import AppSession
from monitor import DisturbGuard

guard = DisturbGuard(); guard.start()
with AppSession(doc='/tmp/pd-editor-dev/bgtest/doc.md') as app:
    app.click(600, 300)          # 应用内注入的点击
    app.type('hello')            # 应用内注入的输入
    app.key('cmd-s')             # 应用内注入的按键
    app.shot('/tmp/pd-editor-dev/bgtest/shots/x.png')  # 离屏渲染截图
report = guard.stop_and_report()   # 前台 / 窗口 / 剪贴板 / 废纸篓全程未变
assert report['ok']
```

## 测试组成

```
cargo test
```

- **单元测试**：各模块的纯函数测试（菜单构成、设置解析与容错、会话恢复计划、pandoc 命令构造、搜索匹配器、图片目录变量等）。
- **Markdown 引擎保真回归**（`src/markdown/fidelity.rs`）：
  - 内置刁钻语料（TRICKY）逐字节往返；
  - 规范示例语料：从 JSON 文件加载（字段取 `commonmark` / `gfm` 分组，每项含 `md`）。路径由环境变量 `PD_EDITOR_CORPUS` / `PD_EDITOR_CORPUS_GFM` 指定；**两个变量未设置时按固定缺省路径查找，文件不存在则自动跳过该组语料**（不影响其余测试，需要时可自行生成 spec 示例 JSON）；
  - 项目自身的 README（"## 已知限制" 之前的正文）也作为语料参与往返回归；
  - 每条语料跑：解析 roundtrip、逐位置插入/删除模糊、块级操作、行内样式操作、查找替换、表格行列操作等不变量断言。规范示例中极端转义/自动链接等结构的样式操作边界以"可见文字不丢字"为准（源码精确还原在这些结构上没有稳定语义，详见该模块注释）。
- 系统交互路径（原生菜单点击、打开/保存面板、拖放、红绿灯关窗）不在 `cargo test` 覆盖范围内，用 gpui-kit driver 自动化或人工验证。

## CI 与发布

构建流水线在 `.github/workflows/build.yml`（push 到 `main`、PR 与手动触发 `workflow_dispatch` 均会运行）：

| Job | Runner | 产物 | 说明 |
| --- | --- | --- | --- |
| `macos` ×2 | `macos-latest` | `PdEditor-macOS-arm64.zip` / `-x64.zip` | `.app` 打包（Info.plist + 由 `assets/icon/icon.png` 生成 icns），冒烟为启动 10 秒存活的非阻塞检查；Intel 包经 Rosetta 运行 |
| `windows` ×3 | `windows-2025` | `PdEditor-windows-{x64,x86,arm64}.zip` | x86 在 x64 runner 上交叉构建并经 WoW64 冒烟（x64 Windows 可直接运行 32 位程序）；arm64 交叉构建（VS 自带 ARM64 工具，无模拟不冒烟）；x64 / x86 包校验 exe 内嵌的图标与版本资源（`build.rs` + winresource） |
| `linux` ×2 | `ubuntu-24.04` / `ubuntu-24.04-arm` | `PdEditor-linux-{x64,arm64}.tar.gz` | tar.gz 含二进制、`PdEditor.desktop`、hicolor 图标与 `INSTALL.md`；冒烟为 xvfb + mesa 软件 Vulkan（lavapipe）起真窗口 |

Linux 32 位（`i686-unknown-linux-gnu`）暂未提供：Ubuntu 24.04 的 i386 架构没有 `-dev` 开发包，需要 Debian 容器多架构交叉构建（`gcc-i686-linux-gnu` + 依赖库的 `:i386` 版本），工作量与收益不匹配，暂缓。
