// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! `.mdm` header and block parser.
//!
//! Mirrors `mdm_parse` (`echarts.lua:2904-2971`). One deliberate difference: a
//! data row keeps its column positions (`Option<f64>` per cell) instead of the
//! Lua's `table.insert(vals, nil)` truncation, so a bad cell drops only its own
//! point and never shifts the following columns.

use echan_model::{Diagnostic, Severity};
use serde_json::Value;

/// Maximum number of `BEGIN_DB` blocks accepted.
pub const MAX_BLOCKS: usize = 1024;
/// Maximum number of columns accepted in one block header.
pub const MAX_COLUMNS: usize = 256;
/// Maximum number of data rows accepted in one block.
pub const MAX_ROWS: usize = 200_000;

/// One parsed `.mdm` file.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub blocks: Vec<Block>,
    /// Non-fatal notes (rows with a missing or extra cell).
    pub warnings: Vec<Diagnostic>,
}

/// One `BEGIN_DB … END_DB` block.
#[derive(Clone, Debug, Default)]
pub struct Block {
    /// `ICCAP_VAR name value` declarations, in file order.
    pub vars: Vec<(String, Value)>,
    pub columns: Vec<String>,
    /// One `Option<f64>` per column position; `None` marks a missing or
    /// non-numeric cell.
    pub rows: Vec<Vec<Option<f64>>>,
}

impl Block {
    /// Zero-based index of a column by exact name.
    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column == name)
    }
}

/// Parses one `.mdm` document.
///
/// A block without a `#` column line and a document without any block are
/// errors; the three size caps return `source.mdm-too-many` immediately.
pub fn parse_mdm(text: &str) -> Result<Parsed, Vec<Diagnostic>> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut parsed = Parsed::default();
    let mut in_header = false;
    let mut in_inputs = false;
    let mut in_outputs = false;
    let mut current: Option<Block> = None;

    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        let line_number = index + 1;

        if let Some(block) = current.as_mut() {
            if line == "END_DB" {
                finish_block(current.take().expect("open block"), &mut parsed)?;
                continue;
            }
            if line.starts_with("ICCAP_VAR") {
                let mut tokens = line.split_whitespace();
                let _ = tokens.next();
                if let (Some(name), Some(value)) = (tokens.next(), tokens.next()) {
                    let value = value
                        .parse::<f64>()
                        .ok()
                        .filter(|number| number.is_finite())
                        .map_or_else(|| Value::String(value.to_string()), number_value);
                    block.vars.push((name.to_string(), value));
                }
                continue;
            }
            if let Some(columns) = line.strip_prefix('#') {
                for column in columns.split_whitespace() {
                    if block.columns.len() == MAX_COLUMNS {
                        return Err(vec![too_many(format!("more than {MAX_COLUMNS} columns"))]);
                    }
                    block.columns.push(column.to_string());
                }
                continue;
            }
            if line.is_empty() || line.starts_with('!') {
                continue;
            }
            if block.rows.len() == MAX_ROWS {
                return Err(vec![too_many(format!("more than {MAX_ROWS} rows"))]);
            }
            let mut row = Vec::new();
            let mut bad = false;
            for token in line.split_whitespace() {
                match token.parse::<f64>().ok().filter(|value| value.is_finite()) {
                    Some(value) => row.push(Some(value)),
                    None => {
                        bad = true;
                        row.push(None);
                    }
                }
            }
            if row.len() > block.columns.len() && !block.columns.is_empty() {
                bad = true;
            }
            if bad {
                parsed.warnings.push(Diagnostic::new(
                    "source.mdm-rows",
                    Severity::Warning,
                    "mdm",
                    format!(
                        "row {line_number} has a missing or extra cell; its columns keep their positions and the affected points are skipped"
                    ),
                ));
            }
            block.rows.push(row);
            continue;
        }

        match line {
            "BEGIN_HEADER" => in_header = true,
            "END_HEADER" => {
                in_header = false;
                in_inputs = false;
                in_outputs = false;
            }
            "BEGIN_DB" => {
                if parsed.blocks.len() == MAX_BLOCKS {
                    return Err(vec![too_many(format!("more than {MAX_BLOCKS} blocks"))]);
                }
                current = Some(Block::default());
            }
            _ if in_header => {
                if line == "ICCAP_INPUTS" {
                    in_inputs = true;
                    in_outputs = false;
                } else if line == "ICCAP_OUTPUTS" {
                    in_outputs = true;
                    in_inputs = false;
                } else if !line.is_empty() && !line.starts_with('!') {
                    let Some(name) = line.split_whitespace().next() else {
                        continue;
                    };
                    // A numeric first token continues the previous input's
                    // sweep specification (`29 0.05`), not a new name.
                    if name.parse::<f64>().is_ok() {
                        continue;
                    }
                    if in_inputs {
                        parsed.inputs.push(name.to_string());
                    } else if in_outputs {
                        parsed.outputs.push(name.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(block) = current.take() {
        finish_block(block, &mut parsed)?;
    }
    if parsed.blocks.is_empty() {
        return Err(vec![Diagnostic::new(
            "source.mdm-parse",
            Severity::Error,
            "mdm",
            "no BEGIN_DB/END_DB block found in the .mdm file",
        )]);
    }

    Ok(parsed)
}

fn finish_block(block: Block, parsed: &mut Parsed) -> Result<(), Vec<Diagnostic>> {
    if block.columns.is_empty() {
        return Err(vec![Diagnostic::new(
            "source.mdm-parse",
            Severity::Error,
            "mdm",
            "a BEGIN_DB block has no '#column' header line",
        )]);
    }
    parsed.blocks.push(block);
    Ok(())
}

fn number_value(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn too_many(message: String) -> Diagnostic {
    Diagnostic::new(
        "source.mdm-too-many",
        Severity::Error,
        "mdm",
        format!("{message}; the file exceeds the admitted resource limits"),
    )
}

#[cfg(test)]
mod tests {
    use echan_model::Severity;

    use super::parse_mdm;

    #[test]
    fn parses_inputs_outputs_blocks_vars_and_columns() {
        let text = include_str!("../../../../fixtures/sources/sparams/FO_high_vbe.mdm");
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(parsed.outputs, ["ib", "ic"]);
        assert_eq!(parsed.inputs, ["vb", "vc"]);
        assert_eq!(parsed.blocks.len(), 5);
        assert_eq!(parsed.blocks[0].columns, ["vc", "ib", "ic"]);
        assert_eq!(parsed.blocks[0].rows.len(), 29);
        assert_eq!(
            parsed.blocks[0].vars,
            [("vb".to_string(), serde_json::json!(0.8))]
        );
    }

    #[test]
    fn a_bad_cell_keeps_the_row_and_its_positions() {
        let text = "BEGIN_DB\n #a b c\n 1 2 3\n 4 xx 6\nEND_DB\n";
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(parsed.blocks[0].rows[1], vec![Some(4.0), None, Some(6.0)]);
        assert_eq!(parsed.warnings.len(), 1);
        assert_eq!(parsed.warnings[0].code, "source.mdm-rows");
        assert_eq!(parsed.warnings[0].severity, Severity::Warning);
    }

    #[test]
    fn a_block_without_columns_is_an_error() {
        let error = parse_mdm("BEGIN_DB\n 1 2 3\nEND_DB\n").expect_err("no columns");
        assert_eq!(error[0].code, "source.mdm-parse");
        assert_eq!(error[0].severity, Severity::Error);
    }

    #[test]
    fn a_file_without_blocks_is_an_error() {
        let error = parse_mdm("BEGIN_HEADER\nICCAPP_INPUTS\nEND_HEADER\n").expect_err("no blocks");
        assert_eq!(error[0].code, "source.mdm-parse");
    }

    #[test]
    fn comments_and_header_columns_are_ignored() {
        let text = "! comment # not a column\nBEGIN_HEADER\n ICCAP_INPUTS\n  vb V # x\nEND_HEADER\nBEGIN_DB\n ! note\n #vc ib\n 1 2\nEND_DB\n";
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(parsed.inputs, ["vb"]);
        assert_eq!(parsed.blocks[0].columns, ["vc", "ib"]);
        assert_eq!(parsed.blocks[0].rows, vec![vec![Some(1.0), Some(2.0)]]);
    }

    #[test]
    fn crlf_and_cr_normalize() {
        let text = "BEGIN_DB\r\n #a b\r\n 1 2\r\nEND_DB\r\n";
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(parsed.blocks[0].columns, ["a", "b"]);
        assert_eq!(parsed.blocks[0].rows, vec![vec![Some(1.0), Some(2.0)]]);
    }

    #[test]
    fn a_row_wider_than_the_header_warns_once() {
        let text = "BEGIN_DB\n #a b\n 1 2 3\nEND_DB\n";
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(parsed.warnings.len(), 1);
        assert_eq!(parsed.warnings[0].code, "source.mdm-rows");
    }

    #[test]
    fn more_than_1024_blocks_is_rejected() {
        let mut text = String::new();
        for _ in 0..1025 {
            text.push_str("BEGIN_DB\n #a\n 1\nEND_DB\n");
        }
        let error = parse_mdm(&text).expect_err("too many blocks");
        assert_eq!(error[0].code, "source.mdm-too-many");
    }

    #[test]
    fn more_than_256_columns_is_rejected() {
        let columns: Vec<String> = (0..257).map(|i| format!("c{i}")).collect();
        let text = format!("BEGIN_DB\n #{}\nEND_DB\n", columns.join(" "));
        let error = parse_mdm(&text).expect_err("too many columns");
        assert_eq!(error[0].code, "source.mdm-too-many");
    }

    #[test]
    fn more_than_200000_rows_is_rejected() {
        let mut text = String::from("BEGIN_DB\n #a\n");
        for _ in 0..200_001 {
            text.push_str(" 1\n");
        }
        text.push_str("END_DB\n");
        let error = parse_mdm(&text).expect_err("too many rows");
        assert_eq!(error[0].code, "source.mdm-too-many");
    }

    #[test]
    fn column_lookup_is_exact() {
        let text = "BEGIN_DB\n #a b\n 1 2\nEND_DB\n";
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(parsed.blocks[0].column("b"), Some(1));
        assert_eq!(parsed.blocks[0].column("c"), None);
    }

    #[test]
    fn text_var_values_are_kept() {
        let text = "BEGIN_DB\n ICCAP_VAR mode fast\n #a\n 1\nEND_DB\n";
        let parsed = parse_mdm(text).expect("parse");
        assert_eq!(
            parsed.blocks[0].vars,
            [("mode".to_string(), serde_json::json!("fast"))]
        );
    }
}
