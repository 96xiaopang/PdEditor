# 自定义主题

PdEditor 支持用 JSON 数据文件自定义亮 / 暗两套配色与字体排版：把一个 `.json`
文件放进设置目录的 `themes/` 文件夹，重启应用（或在「偏好设置 › 主题」里点
「重新加载」）后即可在偏好设置里选用。**不需要改代码、不需要重新编译。**

- 设置目录：
  - macOS：`~/Library/Application Support/PdEditor/themes/`
  - Windows：`%APPDATA%\PdEditor\themes\`
  - Linux：`~/.local/share/PdEditor/themes/`
- 偏好设置「主题」页的「在 Finder 中显示」按钮可以直接打开这个文件夹。
- 仓库 `docs/theme-examples/` 里有两个可以直接拷走的示例：
  - `paper-light.json`：暖色纸质浅色主题（只调整排版，不换字体族）；
  - `night-dark.json`：高对比深色主题（带等宽字体 `mono_family`）。

## 文件格式

```json
{
  "name": "纸墨",
  "appearance": "light",
  "colors": {
    "surface": "#faf6ef",
    "accent": "#a26432",
    "syntax_string": "#5d7a3a"
  },
  "fonts": {
    "ui_family": "Microsoft YaHei",
    "mono_family": "Courier New",
    "markdown_family": "Source Han Serif SC",
    "base_size": 16.5,
    "line_height": 1.8,
    "content_width": 720
  }
}
```

顶层字段：

| 键 | 类型 | 说明 |
| --- | --- | --- |
| `name` | 字符串 | 显示名；缺省时用文件名（去扩展名）。主题 id 也取文件名去扩展名 |
| `appearance` | `"light"` / `"dark"` / `"both"` | 这份文件适配的外观。缺省 `"both"`（同一份颜色在两种模式下都可选）；`"both"` 时颜色在浅 / 深模式下相同，未指定的字段分别继承浅 / 深内置默认值 |
| `colors` | 对象 | 颜色覆盖，键名见下表；只写想改的字段，其余继承内置默认值 |
| `fonts` | 对象 | 字体与排版覆盖，全部可选；只写想改的字段 |

`colors` 的值是 `#rrggbb` 或 `#rrggbbaa`（8 位为带透明度，`#` 可省略）。

`fonts` 的可选键：

| 键 | 类型 | 合法范围 | 说明 |
| --- | --- | --- | --- |
| `ui_family` | 字符串 | — | 界面字体族（标题栏、侧边栏、状态栏、偏好设置等） |
| `mono_family` | 字符串 | — | 代码字体族（代码块、行内代码、源码模式编辑器）；例如各平台都常见的 `Courier New`（Linux 上通常由 fontconfig 映射到兼容字体） |
| `markdown_family` | 字符串 | — | 正文字体族（Markdown 渲染与活动块编辑器） |
| `base_size` | 数字 | 12–28 | 正文基础字号（px）。标题、代码、表格、间距随它等比缩放；编辑器缩放（⇧⌘=）继续叠加在其上 |
| `line_height` | 数字 | 1.2–2.5 | 正文行高（倍数） |
| `content_width` | 数字 | 480–1200 | 正文列宽（px，超出时两侧留白居中） |

字体族必须已安装：缺失的字族不会让应用崩溃——该字段被忽略并在偏好设置里
给出黄色提示（gpui 对缺失字族的文本布局会 panic，所以在应用前就校验剔除了）。
主题文件不会随系统实时监听：外部修改后在「重新加载」或下次启动时生效。

## 颜色字段表

键名与内置调色板（`src/theme/palette.rs` 的 `LIGHT` / `DARK`）一一对应；
下表由单测 `theme::custom::tests::docs_field_table_is_in_sync_with_code`
从代码生成（每次 `cargo test` 后也会在 `/tmp/pd-editor-dev/themes/field-table.md`
输出一份，便于重新粘贴）：

<!-- 字段表:开始 -->
| 键名 | 含义 | 浅色默认 | 深色默认 |
| --- | --- | --- | --- |
| `chrome` | 标题栏 / 活动栏 / 标签栏 / 状态栏底色 | `#eceef1` | `#191b20` |
| `panel` | 侧边栏底色 | `#f4f5f7` | `#1e2127` |
| `surface` | 编辑区底色 | `#ffffff` | `#22262d` |
| `elevated` | 输入框 / 弹窗 / 菜单 / 通知等浮层底色 | `#ffffff` | `#282c34` |
| `border` | 分割线 / 边框 | `#dcdfe4` | `#2e333c` |
| `border_strong` | 强边框（焦点、hover 描边等） | `#c5cad2` | `#3b414c` |
| `fg` | 主文字 | `#1f242c` | `#dde2e8` |
| `fg_secondary` | 次要文字 | `#515b6b` | `#9fa8b5` |
| `fg_muted` | 弱化文字 / 未激活图标 | `#6b7583` | `#818b99` |
| `fg_faint` | 占位 / 禁用 / 装饰 | `#9aa3af` | `#5b6472` |
| `accent` | 唯一强调色：下划线、链接、列表标记、焦点、光标 | `#1d6fb8` | `#4c9be8` |
| `on_accent` | 强调色底上的深色文字 | `#0f1419` | `#0f1419` |
| `hover_bg` | 行 / 按钮 hover 底色 | `#0000000b` | `#ffffff0d` |
| `selected_bg` | 列表 / 活动栏选中底色（中性灰） | `#00000012` | `#ffffff14` |
| `selection_bg` | 编辑器文本选区底色 | `#1d6fb82e` | `#4c9be852` |
| `current_line_bg` | 编辑器当前行高亮底色 | `#00000009` | `#ffffff08` |
| `scrollbar_thumb` | 滚动条滑块（常态） | `#0000002e` | `#ffffff24` |
| `scrollbar_thumb_hover` | 滚动条滑块（hover） | `#0000004d` | `#ffffff42` |
| `prose` | Markdown 正文 | `#262c35` | `#d6dce3` |
| `heading` | Markdown 标题 | `#11151b` | `#e8ecf1` |
| `link` | 链接 | `#1d6fb8` | `#4c9be8` |
| `muted_text` | 引用文字 / 弱化文字 | `#515b6b` | `#9fa8b5` |
| `quote_border` | 引用块左边线、分割线 | `#c5cad2` | `#3b414c` |
| `code_bg` | 代码块底色 | `#f3f4f6` | `#1b1e24` |
| `inline_code_bg` | 行内代码底色 | `#0000000d` | `#ffffff12` |
| `list_marker` | 列表标记 | `#1d6fb8` | `#4c9be8` |
| `check_mark` | 强调色底上的对勾（任务列表已勾选） | `#ffffff` | `#ffffff` |
| `find_match_bg` | 查找匹配底色 | `#ffc40059` | `#ffc40038` |
| `find_match_current_bg` | 查找当前匹配底色 | `#ffaa008c` | `#ffaa0066` |
| `highlight_bg` | 高亮 ==x== 的底色（荧光笔黄系） | `#ffe0668c` | `#d9a4414d` |
| `error` | 错误文字（TeX 公式报错等） | `#b12f3f` | `#d86c74` |
| `syntax_comment` | 语法高亮：注释 | `#6f7885` | `#76808f` |
| `syntax_keyword` | 语法高亮：关键字 | `#b12f3f` | `#d86c74` |
| `syntax_string` | 语法高亮：字符串 | `#2e7d43` | `#8fc772` |
| `syntax_constant` | 语法高亮：常量 / 数字 / 转义 | `#a15c22` | `#d4976a` |
| `syntax_function` | 语法高亮：函数名 | `#2a6fb0` | `#5fa8e0` |
| `syntax_variable` | 语法高亮：变量 / 属性 | `#8a6a1f` | `#dcbf7a` |
| `syntax_tag` | 语法高亮：标签 | `#2e7d43` | `#8fc772` |
| `syntax_attribute` | 语法高亮：属性 | `#a15c22` | `#d4976a` |
<!-- 字段表:结束 -->

## 生效范围

选中自定义主题后（浅色、深色各自独立选择，设置项为 `theme_light` /
`theme_dark`，值是 `"builtin"` 或文件名去扩展名）：

- 界面（标题栏 / 侧边栏 / 标签栏 / 状态栏 / 浮层 / 命令面板）、编辑区、
  代码块语法配色、gpui-kit 内置组件全部随主题取色；
- 导出 HTML / PDF / 图片的 CSS 颜色与字体、正文字号 / 行高 / 列宽同样跟随
  （导出 PDF 与图片固定使用「浅色模式选中的主题」——打印不适合深色底）；
- 主题切换的圆形扩散转场动画路径保持不变。

## 排错提示

- **列表里没有我的主题**：确认文件扩展名是小写 `.json`、放在设置目录的
  `themes/` 子目录下；`appearance` 与当前模式的候选列不匹配时不出现在该列。
- **改了没生效**：点偏好设置「主题」页的「重新加载」，或重启应用。
- **候选行下有黄色提示**：某个字段被忽略了（字体未安装 / 数值越界 / 颜色
  格式非法 / 未知键），其余字段仍然生效；把鼠标移到提示上按文字修正即可。
- **整行显示「JSON 解析失败」**：文件不是合法 JSON，整个主题按内置默认值
  处理（仍会出现在列表里并带警告）。
- **选中后界面没变化**：确认选对的列（浅色 / 深色）；「内置」行恢复默认外观。
