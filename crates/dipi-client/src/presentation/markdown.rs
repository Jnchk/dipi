//! Pure markdown parsing helpers (tables, links) shared by frontends.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Right,
    Center,
}

pub fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

pub fn is_table_separator(line: &str) -> bool {
    if !line.contains('-') {
        return false;
    }
    let cells = split_table_row(line);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            !cell.is_empty()
                && cell.contains('-')
                && cell.chars().all(|c| c == '-' || c == ':' || c == ' ')
        })
}

pub fn table_aligns(separators: &[String], cols: usize) -> Vec<TableAlign> {
    (0..cols)
        .map(|i| {
            let sep = separators.get(i).map(String::as_str).unwrap_or("---");
            if sep.starts_with(':') && sep.ends_with(':') {
                TableAlign::Center
            } else if sep.ends_with(':') {
                TableAlign::Right
            } else {
                TableAlign::Left
            }
        })
        .collect()
}

pub fn table_column_widths(natural: &[usize], max_width: usize, overhead: usize) -> Vec<usize> {
    let mut widths: Vec<usize> = natural.iter().map(|w| (*w).clamp(1, max_width)).collect();
    while widths.iter().sum::<usize>() + overhead > max_width {
        let Some((widest, _)) = widths
            .iter()
            .enumerate()
            .filter(|(_, w)| **w > 1)
            .max_by_key(|(_, w)| **w)
        else {
            break;
        };
        widths[widest] -= 1;
    }
    widths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_split_align_and_shrink_columns() {
        assert_eq!(split_table_row("| a | b |"), vec!["a", "b"]);
        assert!(is_table_separator("| --- | :---: | ---: |"));
        assert!(!is_table_separator("| a | b |"));
        let aligns = table_aligns(&["---".into(), ":---:".into(), "---:".into()], 3);
        assert_eq!(
            aligns,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        assert_eq!(table_column_widths(&[10, 20], 20, 7), vec![7, 6]);
    }
}
