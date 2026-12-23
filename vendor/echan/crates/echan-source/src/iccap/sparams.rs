// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! S-parameter pair discovery and `y=` reserved-word resolution.
//!
//! Mirrors `mdm_get_sparam_pairs` / `mdm_parse_sparam_token` /
//! `mdm_resolve_sparams` (`echarts.lua:3059-3124`) and the reserved-word block
//! of `mdm_build_xy_config` (`3685-3760`).

use echan_model::{Diagnostic, Severity};
use serde_json::{Value, json};

use super::parse::Block;
use crate::touchstone::series::format_g;

/// One `R:S(i,j)` / `I:S(i,j)` column pair found in a block header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub i: usize,
    pub j: usize,
    pub re_col: String,
    pub im_col: String,
    pub label: String,
}

/// Every complete pair, in the order of the `R:` columns.
pub fn pairs(columns: &[String]) -> Vec<Pair> {
    let mut found = Vec::new();
    for column in columns {
        let Some((i, j)) = split_pair_column(column) else {
            continue;
        };
        let im_col = format!("I:S({i},{j})");
        if !columns.iter().any(|candidate| candidate == &im_col) {
            continue;
        }
        found.push(Pair {
            i,
            j,
            re_col: column.clone(),
            im_col,
            label: format!("S{i}{j}"),
        });
    }
    found
}

/// `R:S(1,2)` → `(1, 2)`.
fn split_pair_column(column: &str) -> Option<(usize, usize)> {
    let rest = column.strip_prefix("R:S(")?;
    let rest = rest.strip_suffix(')')?;
    let (i, j) = rest.split_once(',')?;
    Some((i.parse().ok()?, j.parse().ok()?))
}

/// The `(Re, Im)` points of one pair in one block, as ECharts data.
///
/// With an `x` column the point is `{"name":"freq=1e+09","value":[re,im]}`
/// (the name carries the raw x value, `%.6g`, for the tooltip); without it the
/// point is the bare pair. Cells are rounded to six decimals (`%.6f`), as the
/// Lua does (`mdm_extract_complex_points`).
pub fn complex_points(block: &Block, pair: &Pair, x: Option<&str>) -> Vec<Value> {
    let (Some(re_index), Some(im_index)) = (block.column(&pair.re_col), block.column(&pair.im_col))
    else {
        return Vec::new();
    };
    let x_index = x.and_then(|name| block.column(name));
    let mut points = Vec::new();
    for row in &block.rows {
        let (Some(re), Some(im)) = (
            row.get(re_index).copied().flatten(),
            row.get(im_index).copied().flatten(),
        ) else {
            continue;
        };
        let value = json!([fixed(re, 6), fixed(im, 6)]);
        let point = match (x, x_index) {
            (Some(name), Some(index)) => match row.get(index).copied().flatten() {
                Some(xv) => json!({
                    "name": format!("{name}={}", format_g(xv, 6)),
                    "value": value,
                }),
                None => continue,
            },
            _ => value,
        };
        points.push(point);
    }
    points
}

/// `%.6f`-compatible rounding: format the exact binary value and parse it
/// back, so ties round as glibc's printf does (a `×10^6` multiply does not).
fn fixed(value: f64, decimals: usize) -> f64 {
    format!("{value:.decimals$}").parse().unwrap_or(value)
}

/// The `(|S|, ∠S°)` points of one pair in one block, as ECharts polar data.
///
/// The radius is rounded to six decimals and the angle to four, as the Lua
/// does (`mdm_build_polar_config`).
pub fn polar_points(block: &Block, pair: &Pair, x: Option<&str>) -> Vec<Value> {
    let (Some(re_index), Some(im_index)) = (block.column(&pair.re_col), block.column(&pair.im_col))
    else {
        return Vec::new();
    };
    let x_index = x.and_then(|name| block.column(name));
    let mut points = Vec::new();
    for row in &block.rows {
        let (Some(re), Some(im)) = (
            row.get(re_index).copied().flatten(),
            row.get(im_index).copied().flatten(),
        ) else {
            continue;
        };
        let radius = re.hypot(im);
        let angle = im.atan2(re).to_degrees();
        let value = json!([fixed(radius, 6), fixed(angle, 4)]);
        let point = match (x, x_index) {
            (Some(name), Some(index)) => match row.get(index).copied().flatten() {
                Some(xv) => json!({
                    "name": format!("{name}={}", format_g(xv, 6)),
                    "value": value,
                }),
                None => continue,
            },
            _ => value,
        };
        points.push(point);
    }
    points
}

/// Resolves the `y=` tokens against the detected pairs.
///
/// No tokens (or any `S` wildcard) means every pair. A token that is neither
/// `S`, `S(i,j)` nor `Sij` is an error naming it; a pair the file does not
/// carry is an error naming the pair.
pub fn resolve_sparams(tokens: &[String], all: &[Pair]) -> Result<Vec<Pair>, Diagnostic> {
    if all.is_empty() {
        return Err(sparam_error(
            "no R:S(i,j)/I:S(i,j) column pair was found in the .mdm file",
        ));
    }
    if tokens.is_empty() || tokens.iter().any(|token| is_wildcard(token)) {
        return Ok(all.to_vec());
    }

    let mut resolved = Vec::with_capacity(tokens.len());
    for token in tokens {
        let Some((i, j)) = parse_token(token) else {
            return Err(sparam_error(format!(
                "S parameter '{token}' is not recognized; expected 'S', 'S(i,j)' or 'Sij'"
            )));
        };
        let pair = all
            .iter()
            .find(|pair| pair.i == i && pair.j == j)
            .ok_or_else(|| {
                sparam_error(format!("S parameter S{i}{j} is missing from the .mdm file"))
            })?;
        resolved.push(pair.clone());
    }
    Ok(resolved)
}

fn is_wildcard(token: &str) -> bool {
    let compact: String = token.chars().filter(|c| !c.is_whitespace()).collect();
    compact.is_empty() || compact.eq_ignore_ascii_case("S")
}

/// `S(1,1)` or `S11` → `(1, 1)`; anything else → `None`.
fn parse_token(token: &str) -> Option<(usize, usize)> {
    let compact: String = token.chars().filter(|c| !c.is_whitespace()).collect();
    let rest = compact
        .strip_prefix('S')
        .or_else(|| compact.strip_prefix('s'))?;
    if let Some(paren) = rest.strip_prefix('(') {
        let paren = paren.strip_suffix(')')?;
        let (i, j) = paren.split_once(',')?;
        return Some((i.parse().ok()?, j.parse().ok()?));
    }
    let digits: Vec<char> = rest.chars().collect();
    if digits.len() == 2 {
        let i = digits[0].to_digit(10)? as usize;
        let j = digits[1].to_digit(10)? as usize;
        return Some((i, j));
    }
    None
}

fn sparam_error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("source.mdm-sparam-pair", Severity::Error, "mdm", message)
}

#[cfg(test)]
mod tests {
    use super::{Pair, pairs, resolve_sparams};

    fn columns() -> Vec<String> {
        [
            "freq", "R:S(1,1)", "I:S(1,1)", "R:S(1,2)", "I:S(1,2)", "R:S(2,1)", "I:S(2,1)",
            "R:S(2,2)", "I:S(2,2)",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn pairs_follow_the_column_order() {
        let found = pairs(&columns());
        assert_eq!(found.len(), 4);
        assert_eq!(
            found[0],
            Pair {
                i: 1,
                j: 1,
                re_col: "R:S(1,1)".into(),
                im_col: "I:S(1,1)".into(),
                label: "S11".into(),
            }
        );
        assert_eq!(
            found
                .iter()
                .map(|pair| pair.label.as_str())
                .collect::<Vec<_>>(),
            ["S11", "S12", "S21", "S22"]
        );
    }

    #[test]
    fn an_imaginary_column_is_required() {
        let found = pairs(&["R:S(1,1)".to_string(), "I:S(1,2)".to_string()]);
        assert!(found.is_empty());
    }

    #[test]
    fn smith_spellings_resolve_against_the_pairs() {
        let found = pairs(&columns());
        assert_eq!(
            resolve_sparams(&["S(1,1)".to_string()], &found).unwrap()[0].label,
            "S11"
        );
        assert_eq!(
            resolve_sparams(&["S11".to_string(), "S(2,2)".to_string()], &found).unwrap()[0].label,
            "S11"
        );
        assert_eq!(
            resolve_sparams(&[" S(1,2) ".to_string()], &found).unwrap()[0].label,
            "S12"
        );
    }

    #[test]
    fn a_bare_s_wildcard_resolves_every_pair() {
        let found = pairs(&columns());
        assert_eq!(
            resolve_sparams(&["S".to_string()], &found).unwrap().len(),
            4
        );
        assert_eq!(resolve_sparams(&[], &found).unwrap().len(), 4);
    }

    #[test]
    fn an_unknown_or_missing_pair_is_an_error() {
        let found = pairs(&columns());
        let resolved =
            resolve_sparams(&["S(2,2)".to_string(), "S(1,2)".to_string()], &found).unwrap();
        assert_eq!(resolved.len(), 2);
        let error = resolve_sparams(&["magS11".to_string()], &found).expect_err("not a token");
        assert!(error.message.contains("magS11"));
        let error = resolve_sparams(&["S(3,3)".to_string()], &found).expect_err("missing");
        assert!(error.message.contains("S33"));
    }

    #[test]
    fn no_pair_columns_is_an_error() {
        let error = resolve_sparams(&["S(1,1)".to_string()], &[]).expect_err("no pairs");
        assert_eq!(error.code, "source.mdm-sparam-pair");
    }
}
