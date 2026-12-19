//! 表格块模型：解析 / 规范写出 / 行列操作（纯函数，可单测）。
//!
//! `rows[0]` 是表头行；分隔行不保存在模型里，由 `aligns` 在 `to_source`
//! 时重新生成。未编辑过的表格保存时原样不动由调用方保证：只有单元格或
//! 结构变化才用 `to_source` 重写该块源码。

// 行列操作 API 由编辑器接入（B2/B3）使用，接入前统一允许未调用告警。
#![allow(dead_code)]

use unicode_width::UnicodeWidthChar as _;

/// 列对齐方式；`None` 表示默认（渲染时按左对齐、源码写 `---`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub aligns: Vec<Align>,
    /// 全部行（含表头），每格为该格的行内源码。
    pub rows: Vec<Vec<String>>,
}

/// 最宽列超过这个显示宽度时 `to_source` 不再补齐空格。
const MAX_PAD_WIDTH: usize = 60;

impl Table {
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn col_count(&self) -> usize {
        self.aligns.len()
    }

    /// 解析表格块源码：表头行 + 分隔行 + 数据行。非法表格返回 `None`。
    ///
    /// 按未转义的 `|` 切分；列数以分隔行为准，不足补空、多出的合并进最后一格。
    pub fn parse(source: &str) -> Option<Table> {
        let lines: Vec<&str> = source.lines().collect();
        if lines.len() < 2 {
            return None;
        }
        let aligns_raw = split_row(lines[1]);
        if aligns_raw.is_empty() {
            return None;
        }
        let mut aligns = Vec::with_capacity(aligns_raw.len());
        for cell in &aligns_raw {
            let cell = cell.trim();
            if cell.is_empty() {
                return None;
            }
            let left = cell.starts_with(':');
            let right = cell.ends_with(':');
            let dashes = cell.trim_start_matches(':').trim_end_matches(':');
            if dashes.is_empty() || !dashes.chars().all(|ch| ch == '-') {
                return None;
            }
            aligns.push(match (left, right) {
                (true, true) => Align::Center,
                (true, false) => Align::Left,
                (false, true) => Align::Right,
                (false, false) => Align::None,
            });
        }
        let columns = aligns.len();
        let header = normalize(split_row(lines[0]), columns);
        let mut rows = vec![header];
        for line in &lines[2..] {
            rows.push(normalize(split_row(line), columns));
        }
        Some(Table { aligns, rows })
    }

    /// 规范写出：`| a | b |`。分隔行按 aligns 生成；列按显示宽度对齐
    /// （CJK/全角 = 2），最宽列超过 60 时不再补齐；格内 `|` 转义为 `\|`。
    pub fn to_source(&self) -> String {
        let columns = self.col_count();
        // 只转义未转义的 `|`，已带 `\|` 的保持原样（写出可幂等 roundtrip）。
        let escape = |cell: &str| {
            let mut out = String::with_capacity(cell.len() + 2);
            let mut escaped = false;
            for ch in cell.chars() {
                if escaped {
                    out.push(ch);
                    escaped = false;
                    continue;
                }
                match ch {
                    '\\' => {
                        out.push(ch);
                        escaped = true;
                    }
                    '|' => {
                        out.push('\\');
                        out.push('|');
                    }
                    _ => out.push(ch),
                }
            }
            out
        };
        // 全部单元格先转义，宽度按转义后的显示宽度计算（写出即 roundtrip 稳定）。
        let escaped_rows: Vec<Vec<String>> = self
            .rows
            .iter()
            .map(|row| {
                (0..columns)
                    .map(|col| escape(row.get(col).map(String::as_str).unwrap_or("")))
                    .collect()
            })
            .collect();
        let sep_cells: Vec<String> = (0..columns)
            .map(|col| match self.aligns[col] {
                Align::Left => ":---".to_string(),
                Align::Center => ":---:".to_string(),
                Align::Right => "---:".to_string(),
                Align::None => "---".to_string(),
            })
            .collect();
        // 每列显示宽度（不含两侧管道），超出上限时该列不参与补齐。
        let mut widths = vec![0usize; columns];
        let mut capped = vec![false; columns];
        let mut measure = |row: &[String]| {
            for (col, cell) in row.iter().enumerate() {
                let width = display_width(cell);
                if width > MAX_PAD_WIDTH {
                    capped[col] = true;
                }
                widths[col] = widths[col].max(width);
            }
        };
        for row in &escaped_rows {
            measure(row);
        }
        measure(&sep_cells);
        let render_row = |row: &[String]| {
            let mut out = String::from("|");
            for col in 0..columns {
                let cell = row.get(col).map(String::as_str).unwrap_or("");
                let width = display_width(cell);
                let (left, right) = match self.aligns[col] {
                    Align::Center => {
                        let pad = widths[col].saturating_sub(width);
                        (pad / 2, pad - pad / 2)
                    }
                    Align::Right => (widths[col].saturating_sub(width), 0),
                    _ => (0, widths[col].saturating_sub(width)),
                };
                out.push(' ');
                if !capped[col] {
                    out.push_str(&" ".repeat(left));
                }
                out.push_str(cell);
                if !capped[col] {
                    out.push_str(&" ".repeat(right));
                }
                out.push_str(" |");
            }
            out
        };
        let mut lines = Vec::with_capacity(self.rows.len() + 1);
        lines.push(render_row(&escaped_rows[0]));
        lines.push(render_row(&sep_cells));
        for row in escaped_rows.iter().skip(1) {
            lines.push(render_row(row));
        }
        lines.join("\n")
    }

    /// 在 `row` 之前（`after=false`）或之后（`after=true`）插入一个空行。
    pub fn insert_row(&mut self, row: usize, after: bool) {
        let at = (if after { row + 1 } else { row }).min(self.rows.len());
        self.rows.insert(at, vec![String::new(); self.col_count()]);
    }

    /// 删除行；只剩一行时不删（返回 false 表示未变化）。
    pub fn remove_row(&mut self, row: usize) -> bool {
        if self.rows.len() <= 1 || row >= self.rows.len() {
            return false;
        }
        self.rows.remove(row);
        true
    }

    /// 在 `col` 左侧（`after=false`）或右侧（`after=true`）插入一个空列。
    pub fn insert_col(&mut self, col: usize, after: bool) {
        let at = (if after { col + 1 } else { col }).min(self.col_count());
        self.aligns.insert(at, Align::None);
        for row in &mut self.rows {
            row.insert(at.min(row.len()), String::new());
        }
    }

    /// 删除列；只剩一列时不删（返回 false 表示未变化）。
    pub fn remove_col(&mut self, col: usize) -> bool {
        if self.col_count() <= 1 || col >= self.col_count() {
            return false;
        }
        self.aligns.remove(col);
        for row in &mut self.rows {
            if col < row.len() {
                row.remove(col);
            }
        }
        true
    }

    /// 调整为 `rows × cols`（含表头）：新增行列补在末尾、内容为空；减少时从末尾删。
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let rows = rows.max(1);
        let cols = cols.max(1);
        self.aligns.resize(cols, Align::None);
        self.rows.resize(rows, vec![String::new(); cols]);
        for row in &mut self.rows {
            row.resize(cols, String::new());
        }
    }

    /// 设置某列对齐；`Align::None` 为默认。再次设置相同值时也按 None 处理由调用方决定。
    pub fn set_align(&mut self, col: usize, align: Align) {
        if col < self.aligns.len() {
            self.aligns[col] = align;
        }
    }

    /// 某格的行内源码。
    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.rows
            .get(row)
            .and_then(|cells| cells.get(col))
            .map(String::as_str)
            .unwrap_or("")
    }

    /// 覆盖某格行内源码；越界时忽略。
    pub fn set_cell(&mut self, row: usize, col: usize, value: String) {
        let columns = self.col_count();
        if row >= self.rows.len() || col >= columns {
            return;
        }
        let cells = &mut self.rows[row];
        if col < cells.len() {
            cells[col] = value;
        }
    }

    /// 所有格的行内源码按行拼接（渲染用，含表头）。
    pub fn cells_iter(&self) -> impl Iterator<Item = (usize, usize, &str)> {
        let columns = self.col_count();
        self.rows.iter().enumerate().flat_map(move |(row, cells)| {
            cells
                .iter()
                .take(columns)
                .enumerate()
                .map(move |(col, cell)| (row, col, cell.as_str()))
        })
    }

    /// 当前源码是否已经符合 `to_source` 的规范写出（未变的表格保存时无需重写）。
    pub fn is_canonical(&self, source: &str) -> bool {
        self.to_source() == source
    }
}

/// 按未转义的 `|` 切分一行，去掉首尾可选的外框竖线；格内首尾空白去掉。
pub fn split_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in trimmed.chars() {
        if escaped {
            // 转义的竖线还原为字面 `|`：与 to_source 的转义互补，
            // 保证 parse → to_source → parse 幂等；其它转义对原样保留。
            if ch != '|' {
                current.push('\\');
            }
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            // 反斜杠先不写入：若是 `\|` 则丢弃反斜杠还原竖线，
            // 否则与被转义字符一起写入。
            '\\' => escaped = true,
            '|' => cells.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    if escaped {
        current.push('\\');
    }
    cells.push(current);
    if trimmed.starts_with('|') && !cells.is_empty() {
        cells.remove(0);
    }
    if trimmed.ends_with('|') && !trimmed.ends_with("\\|") && !cells.is_empty() {
        cells.pop();
    }
    cells
        .into_iter()
        .map(|cell| cell.trim().to_string())
        .collect()
}

fn normalize(mut cells: Vec<String>, columns: usize) -> Vec<String> {
    if cells.len() > columns && columns > 0 {
        // 多出的列合并进最后一格（保留原始 `|`，不做转义处理）。
        let extra: Vec<String> = cells.drain(columns..).collect();
        if let Some(last) = cells.last_mut() {
            for part in extra {
                last.push_str(" | ");
                last.push_str(&part);
            }
        }
    }
    cells.resize(columns, String::new());
    cells
}

/// 显示宽度：CJK/全角字符按 2，其余按 1（按字符逐个判断）。
pub fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| ch.width().unwrap_or(0).min(2))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_table() {
        let table = Table::parse("| 左 | 中 | 右 |\n| :-- | :-: | --: |\n| 1 | 2 | 3 |\n")
            .expect("valid table");
        assert_eq!(
            table.aligns,
            vec![Align::Left, Align::Center, Align::Right]
        );
        assert_eq!(table.row_count(), 2);
        assert_eq!(table.cell(0, 0), "左");
        assert_eq!(table.cell(1, 2), "3");
    }

    #[test]
    fn parse_without_outer_pipes_and_short_rows() {
        let table =
            Table::parse("a | b\n--- | ---\n1\nx | y | z").expect("valid table");
        assert_eq!(table.col_count(), 2);
        assert_eq!(table.cell(1, 0), "1");
        assert_eq!(table.cell(1, 1), "");
        // 多出的列合并进最后一格。
        assert_eq!(table.cell(2, 1), "y | z");
    }

    #[test]
    fn parse_escaped_pipe() {
        let table = Table::parse("| a \\| b | c |\n|---|---|\n| 1 | 2 |").expect("valid");
        // 单元格保存还原后的字面竖线；写出时再由 to_source 统一转义。
        assert_eq!(table.cell(0, 0), "a | b");
        assert_eq!(table.to_source(), "| a \\| b | c   |\n| ---    | --- |\n| 1      | 2   |");
    }

    #[test]
    fn parse_rejects_invalid() {
        assert!(Table::parse("| a | b |\n| not delimiter |").is_none());
        assert!(Table::parse("| a | b |").is_none());
        assert!(Table::parse("just text\nmore text").is_none());
    }

    #[test]
    fn to_source_canonical_and_escaping() {
        let table = Table {
            aligns: vec![Align::None, Align::None],
            rows: vec![
                vec!["表头甲".into(), "乙".into()],
                vec!["1".into(), "2".into()],
            ],
        };
        // 列宽 = max(表头 6、分隔行 3、数据 1)；乙 按 3 宽补齐。
        assert_eq!(
            table.to_source(),
            "| 表头甲 | 乙  |\n| ---    | --- |\n| 1      | 2   |"
        );
        // 含竖线的单元格写出时转义，且 roundtrip 保持不变。
        let piped = Table {
            aligns: vec![Align::None],
            rows: vec![vec!["a".into()], vec!["x | y".into()], vec!["b".into()]],
        };
        let source = piped.to_source();
        assert!(source.contains("x \\| y"));
        let reparsed = Table::parse(&source).expect("valid");
        assert_eq!(reparsed.cell(1, 0), "x | y");
        // 转义幂等：再次写出保持一致。
        assert_eq!(reparsed.to_source(), source);
        let twice = Table::parse(&reparsed.to_source()).expect("valid");
        assert_eq!(twice.cell(1, 0), "x | y");
    }

    #[test]
    fn to_source_alignment_markers() {
        let mut table = Table::parse("| a | b | c | d |\n|---|---|---|---|\n| 1 | 2 | 3 | 4 |")
            .expect("valid");
        table.set_align(0, Align::Left);
        table.set_align(1, Align::Center);
        table.set_align(2, Align::Right);
        let source = table.to_source();
        assert!(source.contains("| :---"));
        assert!(source.contains(":---:"));
        assert!(source.contains("---:"));
        let reparsed = Table::parse(&source).expect("valid");
        assert_eq!(
            reparsed.aligns,
            vec![Align::Left, Align::Center, Align::Right, Align::None]
        );
    }

    #[test]
    fn to_source_wide_column_skips_padding() {
        let long = "很".repeat(40); // 显示宽度 80 > 60
        let table = Table {
            aligns: vec![Align::None, Align::None],
            rows: vec![vec![long.clone(), "b".into()], vec!["1".into(), "2".into()]],
        };
        let source = table.to_source();
        // 超宽列不再补齐：最后一个很后面直接是分隔管道。
        assert!(source.contains("很 |"), "capped column must not pad:\n{source}");
        // 分隔行与普通列仍然补齐到各自的宽度。
        assert!(source.lines().any(|line| line == "| --- | --- |"));
        assert!(source.contains("| b   |"));
        let reparsed = Table::parse(&source).expect("valid");
        assert_eq!(reparsed.cell(0, 0), long);
    }

    #[test]
    fn insert_and_remove_rows() {
        let mut table = Table::parse("| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |").expect("valid");
        assert_eq!(table.row_count(), 3);
        table.insert_row(0, true);
        assert_eq!(table.row_count(), 4);
        assert_eq!(table.cell(1, 0), "");
        assert_eq!(table.cell(3, 1), "4");
        table.insert_row(1, false);
        assert_eq!(table.row_count(), 5);
        assert_eq!(table.cell(1, 0), "");
        assert_eq!(table.cell(3, 0), "1");
        assert!(table.remove_row(1));
        assert_eq!(table.row_count(), 4);
        // 逐行删到只剩表头一行时不删。
        while table.remove_row(1) {}
        assert_eq!(table.row_count(), 1);
        assert!(!table.remove_row(0));
    }

    #[test]
    fn insert_and_remove_cols() {
        let mut table = Table::parse("| a | b |\n|---|---|\n| 1 | 2 |").expect("valid");
        table.insert_col(0, false); // 在第 0 列左侧插入
        assert_eq!(table.col_count(), 3);
        assert_eq!(table.cell(1, 0), "");
        assert_eq!(table.cell(1, 1), "1");
        assert_eq!(table.cell(1, 2), "2");
        assert_eq!(table.cell(0, 0), "");
        assert_eq!(table.cell(0, 1), "a");
        table.insert_col(2, true); // 在最后一列右侧插入
        assert_eq!(table.cell(1, 3), "");
        assert_eq!(table.cell(0, 2), "b");
        assert!(table.remove_col(0));
        assert_eq!(table.cell(1, 0), "1");
        // 只剩一列时不删。
        assert!(table.remove_col(0));
        assert!(table.remove_col(0));
        assert_eq!(table.col_count(), 1);
        assert!(!table.remove_col(0));
    }

    #[test]
    fn resize_grows_and_shrinks() {
        let mut table = Table::parse("| a | b |\n|---|---|\n| 1 | 2 |").expect("valid");
        table.resize(3, 4);
        assert_eq!(table.row_count(), 3);
        assert_eq!(table.col_count(), 4);
        assert_eq!(table.cell(0, 0), "a");
        assert_eq!(table.cell(1, 3), "");
        table.resize(2, 1);
        assert_eq!(table.row_count(), 2);
        assert_eq!(table.col_count(), 1);
        assert_eq!(table.cell(1, 0), "1");
    }

    #[test]
    fn set_cell_and_roundtrip() {
        let mut table = Table::parse("| a | b |\n|---|---|\n| 1 | 2 |").expect("valid");
        table.set_cell(1, 1, "中文 **粗**".into());
        let source = table.to_source();
        let reparsed = Table::parse(&source).expect("valid");
        assert_eq!(reparsed.cell(1, 1), "中文 **粗**");
    }

    #[test]
    fn display_width_counts_cjk_as_two() {
        assert_eq!(display_width("ab"), 2);
        assert_eq!(display_width("中文"), 4);
        assert_eq!(display_width("中a"), 3);
    }

    #[test]
    fn parse_of_source_keeps_unedited_bytes() {
        // 非规范源码 parse → to_source 会规范化；调用方只在编辑后才重写。
        let original = "| 左 | 中 |\n| :-- | :-- |\n| 1 | 2 |";
        let table = Table::parse(original).expect("valid");
        assert!(!table.is_canonical(original));
        assert!(table.is_canonical(&table.to_source()));
    }
}
