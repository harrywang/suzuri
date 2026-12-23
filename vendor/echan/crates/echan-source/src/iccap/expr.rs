// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Signed column expressions and the `LINEAR`/`LOG10`/`DB` axis transforms.
//!
//! Mirrors `mdm_parse_expr` / `mdm_resolve_expr_terms` / `mdm_expr_value`
//! (`echarts.lua:3561-3618`) and `mdm_axis_transform` (`3036-3053`).

use crate::iccap::options::AxisType;

/// One term of a parsed expression, with the column still a name.
#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    pub sign: f64,
    pub coefficient: f64,
    pub column: String,
}

/// One term resolved against a block's columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub sign: f64,
    pub coefficient: f64,
    pub index: usize,
}

/// Splits `ic`, `-ic`, `2*ib-0.5*ic` into signed terms.
///
/// Whitespace is removed first; a leading term without a sign is positive.
/// The coefficient pattern is the Lua's `[%d%.]+`, so an exponent in a
/// coefficient is left in the column name, exactly as the filter does.
pub fn parse_expr(text: &str) -> Vec<Term> {
    let compact: String = text
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if compact.is_empty() {
        return Vec::new();
    }
    let normalized = if compact.starts_with('+') || compact.starts_with('-') {
        compact
    } else {
        format!("+{compact}")
    };

    let mut terms = Vec::new();
    let mut sign = 1.0;
    let mut body = String::new();
    let flush = |sign: f64, body: &mut String, terms: &mut Vec<Term>| {
        if body.is_empty() {
            return;
        }
        let (coefficient, column) = match body.split_once('*') {
            Some((prefix, rest)) if is_lua_number(prefix) && !rest.is_empty() => {
                (prefix.parse::<f64>().unwrap_or(1.0), rest.to_string())
            }
            _ => (1.0, body.clone()),
        };
        terms.push(Term {
            sign,
            coefficient,
            column,
        });
        body.clear();
    };
    for character in normalized.chars() {
        match character {
            '+' | '-' => {
                flush(sign, &mut body, &mut terms);
                sign = if character == '-' { -1.0 } else { 1.0 };
            }
            _ => body.push(character),
        }
    }
    flush(sign, &mut body, &mut terms);
    terms
}

/// The Lua's `[%d%.]+` coefficient pattern.
fn is_lua_number(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
}

/// Resolves every term against `columns`, returning the first missing name.
pub fn resolve(terms: &[Term], columns: &[String]) -> Result<Vec<Resolved>, String> {
    let mut resolved = Vec::with_capacity(terms.len());
    for term in terms {
        let index = columns
            .iter()
            .position(|column| column == &term.column)
            .ok_or_else(|| term.column.clone())?;
        resolved.push(Resolved {
            sign: term.sign,
            coefficient: term.coefficient,
            index,
        });
    }
    Ok(resolved)
}

/// Evaluates a resolved expression on one row; any missing cell drops it.
pub fn value(resolved: &[Resolved], row: &[Option<f64>]) -> Option<f64> {
    let mut sum = 0.0;
    for term in resolved {
        let cell = row.get(term.index).copied().flatten()?;
        sum += term.sign * term.coefficient * cell;
    }
    Some(sum)
}

/// `LINEAR` passes the value through, `LOG10` takes the absolute value (the
/// log scale belongs to ECharts' `log` axis), `DB` is `20·log10(|v|)`.
pub fn axis_transform(value: f64, axis: AxisType) -> Option<f64> {
    match axis {
        AxisType::Log10 => {
            let magnitude = value.abs();
            (magnitude != 0.0).then_some(magnitude)
        }
        AxisType::Db => {
            let magnitude = value.abs();
            if magnitude <= 0.0 {
                Some(-200.0)
            } else {
                Some(20.0 * magnitude.log10())
            }
        }
        AxisType::Linear => Some(value),
    }
}

#[cfg(test)]
mod tests {
    use super::{axis_transform, parse_expr, resolve, value};
    use crate::iccap::options::AxisType;

    #[test]
    fn parses_the_signed_grammar() {
        assert_eq!(parse_expr("ic")[0].sign, 1.0);
        assert_eq!(parse_expr("-ic")[0].sign, -1.0);
        let terms = parse_expr("2*ib-0.5*ic");
        assert_eq!(terms.len(), 2);
        assert_eq!((terms[1].sign, terms[1].coefficient), (-1.0, 0.5));
        assert!(parse_expr("  ").is_empty());
        assert_eq!(parse_expr("a + b")[0].column, "a");
        assert_eq!(parse_expr("a + b")[1].sign, 1.0);
    }

    #[test]
    fn a_missing_column_is_named() {
        let terms = parse_expr("2*ib");
        assert_eq!(
            resolve(&terms, &["vc".to_string(), "ic".to_string()]),
            Err("ib".to_string())
        );
    }

    #[test]
    fn a_missing_cell_drops_the_point() {
        let terms = parse_expr("ic");
        let resolved = resolve(&terms, &["vc".to_string(), "ic".to_string()]).expect("resolve");
        assert_eq!(value(&resolved, &[Some(1.0), None]), None);
        assert_eq!(value(&resolved, &[Some(1.0), Some(2.0)]), Some(2.0));
    }

    #[test]
    fn the_expression_sums_signed_scaled_cells() {
        let terms = parse_expr("2*ib-0.5*ic");
        let resolved = resolve(&terms, &["ib".to_string(), "ic".to_string()]).expect("resolve");
        assert_eq!(value(&resolved, &[Some(3.0), Some(4.0)]), Some(4.0));
    }

    #[test]
    fn log10_and_db_follow_the_lua() {
        assert_eq!(axis_transform(-3.0, AxisType::Log10), Some(3.0));
        assert_eq!(axis_transform(0.0, AxisType::Log10), None);
        assert_eq!(axis_transform(0.0, AxisType::Db), Some(-200.0));
        assert!((axis_transform(10.0, AxisType::Db).unwrap() - 20.0).abs() < 1e-9);
        assert_eq!(axis_transform(2.5, AxisType::Linear), Some(2.5));
    }
}
