// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Gnuplot data-block reading.
//!
//! Lines are grouped into blank-line-separated blocks. A line is a data row
//! when its first token is a finite number; non-numeric cells later in the row
//! become missing cells without shifting the remaining columns.

use std::path::Path;

use echan_model::{Diagnostic, Severity};

use crate::gnu::clause::{Every, parse_every};
use crate::gnu::script::Script;
use crate::load::SourceLimits;

/// One block of data rows; each row keeps its column positions.
pub(crate) type Block = Vec<Vec<Option<f64>>>;

/// Maximum number of data blocks in one source.
pub(crate) const MAX_GNU_BLOCKS: usize = 1024;
/// Maximum number of columns in one data row.
pub(crate) const MAX_GNU_COLUMNS: usize = 256;
/// Maximum number of data rows in one source.
pub(crate) const MAX_GNU_ROWS: usize = 200_000;
/// Maximum number of clauses in one plot command.
pub(crate) const MAX_GNU_CLAUSES: usize = 256;

/// Returns whether `line` is a data row (first token numeric).
pub(crate) fn is_data_line(
    line: &str,
    separator: Option<char>,
    commentschars: Option<&str>,
) -> bool {
    let line = line.trim();
    if line.is_empty() || is_comment_line(line, commentschars) {
        return false;
    }
    parse_finite(first_token(line, separator)).is_some()
}

/// Parses raw text into blank-line-separated blocks of numeric rows.
pub(crate) fn parse_blocks(
    text: &str,
    separator: Option<char>,
    commentschars: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Vec<Block>, Diagnostic> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Block = Vec::new();
    let mut total_rows = 0usize;
    let mut missing_rows = 0usize;

    for raw in normalized.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            if !current.is_empty() {
                push_block(&mut blocks, &mut current)?;
            }
            continue;
        }
        if is_comment_line(line, commentschars) {
            continue;
        }
        if !is_data_line(line, separator, commentschars) {
            continue;
        }

        let row = parse_row(line, separator, &mut missing_rows);
        if row.len() > MAX_GNU_COLUMNS {
            return Err(too_many(format!(
                "data row has {} columns; the limit is {MAX_GNU_COLUMNS}",
                row.len()
            )));
        }
        total_rows += 1;
        if total_rows > MAX_GNU_ROWS {
            return Err(too_many(format!("data has more than {MAX_GNU_ROWS} rows")));
        }
        current.push(row);
    }
    if !current.is_empty() {
        push_block(&mut blocks, &mut current)?;
    }

    if missing_rows > 0 {
        diagnostics.push(Diagnostic::new(
            "source.gnu-rows",
            Severity::Warning,
            "gnu",
            format!(
                "{missing_rows} data row(s) contain non-numeric cells; those cells read as missing"
            ),
        ));
    }
    Ok(blocks)
}

fn first_token(line: &str, separator: Option<char>) -> &str {
    match separator {
        Some(separator) => line.split(separator).next().unwrap_or("").trim(),
        None => line.split_whitespace().next().unwrap_or(""),
    }
}

fn is_comment_line(line: &str, commentschars: Option<&str>) -> bool {
    line.chars()
        .next()
        .is_some_and(|character| is_comment_char(character, commentschars))
}

fn is_comment_char(character: char, commentschars: Option<&str>) -> bool {
    character == '#' || commentschars.is_some_and(|chars| chars.contains(character))
}

fn parse_finite(token: &str) -> Option<f64> {
    token.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn parse_row(line: &str, separator: Option<char>, missing_rows: &mut usize) -> Vec<Option<f64>> {
    let mut row = Vec::new();
    let mut missing = false;
    match separator {
        Some(separator) => {
            for field in line.split(separator) {
                let field = field.trim();
                if field.starts_with('#') {
                    break;
                }
                match parse_finite(field) {
                    Some(value) => row.push(Some(value)),
                    None => {
                        row.push(None);
                        missing = true;
                    }
                }
            }
        }
        None => {
            for token in line.split_whitespace() {
                if token.starts_with('#') {
                    break;
                }
                match parse_finite(token) {
                    Some(value) => row.push(Some(value)),
                    None => {
                        row.push(None);
                        missing = true;
                    }
                }
            }
        }
    }
    if missing {
        *missing_rows += 1;
    }
    row
}

fn push_block(blocks: &mut Vec<Block>, current: &mut Block) -> Result<(), Diagnostic> {
    if blocks.len() >= MAX_GNU_BLOCKS {
        return Err(too_many(format!(
            "data has more than {MAX_GNU_BLOCKS} blocks"
        )));
    }
    blocks.push(std::mem::take(current));
    Ok(())
}

fn too_many(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("source.gnu-too-many", Severity::Error, "gnu", message)
}

/// Resolves and reads data for a parsed script.
pub(crate) struct DataContext<'a> {
    pub(crate) script: &'a Script,
    pub(crate) script_path: &'a Path,
    pub(crate) self_blocks: Vec<Block>,
    pub(crate) limits: &'a SourceLimits,
}

impl<'a> DataContext<'a> {
    /// Parses the raw script content for self-file data blocks and records
    /// `source.gnu-rows` diagnostics.
    pub(crate) fn new(
        script: &'a Script,
        script_path: &'a Path,
        source_text: &str,
        limits: &'a SourceLimits,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<DataContext<'a>, Diagnostic> {
        let self_blocks = parse_blocks(
            source_text,
            script.separator,
            script.commentschars.as_deref(),
            diagnostics,
        )?;
        Ok(Self {
            script,
            script_path,
            self_blocks,
            limits,
        })
    }

    /// Resolves clause `clause_index`'s source (self/external/inline), reads
    /// it (with `limits.max_bytes` on external files), parses blocks, applies
    /// the clause's `every`, and returns the selected blocks in order.
    pub(crate) fn blocks_for(
        &self,
        clause_index: usize,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Vec<Block>, Diagnostic> {
        let plot = self
            .script
            .plot
            .as_ref()
            .ok_or_else(|| gnu_data("script has no plot command"))?;
        let clause = plot
            .clauses
            .get(clause_index)
            .ok_or_else(|| gnu_data(format!("clause {clause_index}: missing plot clause")))?;

        let source = self
            .script
            .variable(&clause.source)
            .unwrap_or(clause.source.as_str())
            .to_string();

        let blocks = if source == "-" {
            let index = clause
                .inline_index
                .ok_or_else(|| gnu_data("inline data block missing"))?;
            plot.inline_blocks
                .get(index)
                .cloned()
                .ok_or_else(|| gnu_data("inline data block missing"))?
        } else if self.is_self_source(&source) {
            self.self_blocks.clone()
        } else {
            self.read_external(&source, clause_index, diagnostics)?
        };

        let blocks = if let Some(raw) = clause.every.as_deref() {
            let every = parse_every(raw, &clause.raw)?;
            select_every(&blocks, &every)
        } else {
            blocks
        };
        Ok(blocks)
    }

    fn is_self_source(&self, source: &str) -> bool {
        let source_base = source
            .strip_prefix("./")
            .unwrap_or(source)
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(source);
        if let Some(self_base) = self.script.self_basename()
            && source_base == self_base
        {
            return true;
        }
        let resolved = self
            .script_path
            .parent()
            .unwrap_or(Path::new("."))
            .join(source);
        resolved == self.script_path
    }

    /// Reads an external data file named by the script.
    ///
    /// Script-supplied paths resolve relative to the `.gnu` file (absolute
    /// paths are used as-is) and are trusted input, not sandboxed to the
    /// script directory, matching the Gnuplot source contract.
    fn read_external(
        &self,
        source: &str,
        clause_index: usize,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Vec<Block>, Diagnostic> {
        if source.is_empty() {
            return Err(gnu_data(format!(
                "clause {clause_index}: data source is empty"
            )));
        }
        let path = self
            .script_path
            .parent()
            .unwrap_or(Path::new("."))
            .join(source);
        let metadata = std::fs::metadata(&path).map_err(|error| {
            Diagnostic::new(
                "source.gnu-data",
                Severity::Error,
                "gnu",
                format!(
                    "clause {clause_index}: cannot read data file `{}`: {error}",
                    path.display()
                ),
            )
        })?;
        if metadata.len() > self.limits.max_bytes {
            return Err(Diagnostic::new(
                "source.too-large",
                Severity::Error,
                "gnu",
                format!(
                    "{} is {} bytes; the limit is {} bytes",
                    path.display(),
                    metadata.len(),
                    self.limits.max_bytes
                ),
            ));
        }
        let text = std::fs::read_to_string(&path).map_err(|error| {
            Diagnostic::new(
                "source.gnu-data",
                Severity::Error,
                "gnu",
                format!(
                    "clause {clause_index}: cannot read data file `{}`: {error}",
                    path.display()
                ),
            )
        })?;
        parse_blocks(
            &text,
            self.script.separator,
            self.script.commentschars.as_deref(),
            diagnostics,
        )
    }
}

fn gnu_data(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("source.gnu-data", Severity::Error, "gnu", message)
}

/// Applies gnuplot `every` selection to blocks and rows.
pub(crate) fn select_every(blocks: &[Block], every: &Every) -> Vec<Block> {
    let mut selected = Vec::new();
    let mut block_index = every.start_block;
    while block_index < blocks.len() {
        if let Some(end) = every.end_block
            && block_index > end
        {
            break;
        }
        let block = &blocks[block_index];
        let mut rows = Vec::new();
        let mut point = every.start_point.max(1);
        while point <= block.len() {
            if let Some(end) = every.end_point
                && point > end
            {
                break;
            }
            rows.push(block[point - 1].clone());
            point = match point.checked_add(every.point_incr) {
                Some(next) if next > point => next,
                _ => break,
            };
        }
        selected.push(rows);
        block_index = match block_index.checked_add(every.block_incr) {
            Some(next) if next > block_index => next,
            _ => break,
        };
    }
    selected
}

/// Flattens selected blocks into row references in order.
pub(crate) fn rows_of(blocks: &[Block]) -> impl Iterator<Item = &Vec<Option<f64>>> {
    blocks.iter().flat_map(|block| block.iter())
}

#[cfg(test)]
mod tests {
    use super::{is_data_line, parse_blocks, select_every};
    use crate::gnu::clause::{Every, parse_every};

    fn parse(text: &str) -> (Vec<super::Block>, Vec<echan_model::Diagnostic>) {
        let mut diagnostics = Vec::new();
        let blocks = parse_blocks(text, None, None, &mut diagnostics).expect("parse");
        (blocks, diagnostics)
    }

    #[test]
    fn blank_lines_separate_blocks_and_comments_are_ignored() {
        let (blocks, diagnostics) = parse("# c\n1 2\n3 4\n\n# c\n5 6\n");
        assert!(diagnostics.is_empty());
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].len(), 2);
        assert_eq!(blocks[0][0], vec![Some(1.0), Some(2.0)]);
        assert_eq!(blocks[1][0], vec![Some(5.0), Some(6.0)]);
    }

    #[test]
    fn non_numeric_cells_become_missing_without_shifting_columns() {
        let (blocks, diagnostics) = parse("1 bad 3\n4 5 6\n");
        assert_eq!(blocks[0][0], vec![Some(1.0), None, Some(3.0)]);
        assert_eq!(blocks[0][1], vec![Some(4.0), Some(5.0), Some(6.0)]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "source.gnu-rows");
        assert_eq!(diagnostics[0].severity, echan_model::Severity::Warning);
    }

    #[test]
    fn command_and_terminator_lines_are_not_data() {
        let (blocks, diagnostics) = parse("set xrange [-1:1]\nplot 1\nexit\ne\nE\n1 2\n");
        assert!(diagnostics.is_empty());
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0], vec![vec![Some(1.0), Some(2.0)]]);
    }

    #[test]
    fn hash_ends_a_whitespace_row_and_custom_comment_chars_work() {
        let (blocks, _) = parse("1 2 # comment 9\n");
        assert_eq!(blocks[0][0], vec![Some(1.0), Some(2.0)]);
        let mut diagnostics = Vec::new();
        let blocks =
            parse_blocks("% note\n1 2\n", None, Some("\"%'"), &mut diagnostics).expect("parse");
        assert_eq!(blocks[0][0], vec![Some(1.0), Some(2.0)]);
    }

    #[test]
    fn comma_separator_reads_fields_and_keeps_positions() {
        let mut diagnostics = Vec::new();
        let blocks = parse_blocks("1, bad, 3\n", Some(','), None, &mut diagnostics).expect("parse");
        assert_eq!(blocks[0][0], vec![Some(1.0), None, Some(3.0)]);
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn every_selects_blocks_and_points_in_gnuplot_order() {
        let blocks = vec![
            vec![vec![Some(1.0)], vec![Some(2.0)], vec![Some(3.0)]],
            vec![vec![Some(10.0)], vec![Some(20.0)]],
            vec![vec![Some(100.0)]],
        ];
        let only = parse_every(":::0::0", "c").unwrap();
        assert_eq!(select_every(&blocks, &only).len(), 1);
        let range = parse_every(":::1::2", "c").unwrap();
        let selected = select_every(&blocks, &range);
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0][0][0], Some(10.0));
        assert_eq!(selected[1][0][0], Some(100.0));
        let points = parse_every("2:2:2:0:3:2", "c").unwrap();
        let selected = select_every(&blocks, &points);
        assert_eq!(selected.len(), 2); // blocks 0 and 2
        assert_eq!(selected[0], vec![vec![Some(2.0)]]);
        // Block 2 is selected but its single row is point 1, outside 2..=3.
        assert!(selected[1].is_empty());
        let default = Every {
            point_incr: 1,
            block_incr: 1,
            start_point: 1,
            start_block: 0,
            end_point: None,
            end_block: None,
        };
        assert_eq!(select_every(&blocks, &default).len(), 3);
    }

    #[test]
    fn caps_reject_too_many_columns_and_blocks() {
        let wide = format!("1{}\n", " 1".repeat(256));
        let mut diagnostics = Vec::new();
        let error = parse_blocks(&wide, None, None, &mut diagnostics).expect_err("columns");
        assert_eq!(error.code, "source.gnu-too-many");
        let many_blocks = "1\n\n".repeat(1025);
        let error = parse_blocks(&many_blocks, None, None, &mut diagnostics).expect_err("blocks");
        assert_eq!(error.code, "source.gnu-too-many");
    }

    #[test]
    fn is_data_line_detects_commands_comments_and_numbers() {
        assert!(!is_data_line("exit", None, None));
        assert!(is_data_line("1 2", None, None));
        assert!(!is_data_line("# 1", None, None));
        assert!(!is_data_line("e", None, None));
        assert!(!is_data_line("set xrange [-1:1]", None, None));
    }

    #[test]
    fn blocks_for_resolves_inline_and_self() {
        use crate::load::SourceLimits;
        use std::path::Path;

        let source = "datafilename = \"self.gnu\"\nplot '-' using 1:2, datafilename using 1:2\n10 20\ne\n1 2\n3 4\n";
        let (script, mut diagnostics) = crate::gnu::script::parse(source).expect("parse");
        let limits = SourceLimits::default();
        let ctx = super::DataContext::new(
            &script,
            Path::new("/tmp/self.gnu"),
            source,
            &limits,
            &mut diagnostics,
        )
        .expect("ctx");

        let inline = ctx.blocks_for(0, &mut diagnostics).expect("inline");
        assert_eq!(inline, vec![vec![vec![Some(10.0), Some(20.0)]]]);

        let self_rows = ctx.blocks_for(1, &mut diagnostics).expect("self");
        let flat: Vec<Vec<Option<f64>>> = super::rows_of(&self_rows).cloned().collect();
        assert!(flat.contains(&vec![Some(1.0), Some(2.0)]));
        assert!(flat.contains(&vec![Some(3.0), Some(4.0)]));
        assert!(flat.contains(&vec![Some(10.0), Some(20.0)]));
    }
}
