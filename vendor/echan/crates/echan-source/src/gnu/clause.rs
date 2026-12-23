// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Gnuplot plot-clause splitting and keyword parsing.

use echan_model::{Diagnostic, Severity};

use crate::gnu::script::lex_quoted;

/// One `plot` clause.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlotClause {
    pub raw: String,
    pub source: String,
    pub using: Option<String>,
    pub every: Option<String>,
    pub linecolor: Option<String>,
    pub linestyle: Option<u32>,
    pub pointtype: Option<i32>,
    pub with: Option<String>,
    pub smooth: Option<String>,
    pub title: Option<String>,
    pub inline_index: Option<usize>,
}

/// Point/block stepping for the `every` keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Every {
    pub point_incr: usize,
    pub block_incr: usize,
    pub start_point: usize,
    pub start_block: usize,
    pub end_point: Option<usize>,
    pub end_block: Option<usize>,
}

/// A single `using` column reference (1-based, optionally negated).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UsingField {
    pub column: usize,
    pub negate: bool,
}

/// Splits a `plot` argument list on top-level commas and parses each clause.
pub(crate) fn split_clauses(rest: &str) -> Vec<PlotClause> {
    split_top_level(rest, ',')
        .into_iter()
        .filter_map(|piece| {
            let raw = piece.trim();
            (!raw.is_empty()).then(|| parse_clause(raw))
        })
        .collect()
}

fn parse_clause(raw: &str) -> PlotClause {
    let tokens: Vec<&str> = token_spans(raw)
        .into_iter()
        .map(|(start, end)| &raw[start..end])
        .collect();
    let source = tokens
        .first()
        .map(|token| unquote(token))
        .unwrap_or_default();
    let mut clause = PlotClause {
        raw: raw.to_string(),
        source,
        ..PlotClause::default()
    };

    // Token 0 is the data source; keywords may appear in any order after it.
    let mut index = 1usize;
    while index < tokens.len() {
        let key = tokens[index].to_ascii_lowercase();
        index += 1;
        match key.as_str() {
            "using" | "every" => {
                if let Some(value) = tokens.get(index) {
                    // Kept verbatim: `parse_using`/`parse_every` own validation.
                    let value = (*value).to_string();
                    if key == "using" {
                        clause.using = Some(value);
                    } else {
                        clause.every = Some(value);
                    }
                    index += 1;
                }
            }
            "lc" | "linecolor" => {
                if tokens
                    .get(index)
                    .is_some_and(|token| token.eq_ignore_ascii_case("rgb"))
                {
                    index += 1;
                }
                if let Some(value) = tokens.get(index) {
                    clause.linecolor = Some(unquote(value));
                    index += 1;
                }
            }
            "ls" | "linestyle" => {
                if let Some(value) = tokens
                    .get(index)
                    .and_then(|token| token.parse::<u32>().ok())
                {
                    clause.linestyle = Some(value);
                    index += 1;
                }
            }
            "lt" | "linetype" => {
                // Parsed for shape only; builders currently ignore `linetype`.
                if tokens
                    .get(index)
                    .is_some_and(|token| token.parse::<u32>().is_ok())
                {
                    index += 1;
                }
            }
            "pt" | "pointtype" => {
                if let Some(value) = tokens
                    .get(index)
                    .and_then(|token| token.parse::<i32>().ok())
                {
                    clause.pointtype = Some(value);
                    index += 1;
                }
            }
            "with" => {
                if let Some(value) = tokens.get(index) {
                    clause.with = Some(value.to_ascii_lowercase());
                    index += 1;
                }
            }
            "smooth" => {
                if let Some(value) = tokens.get(index) {
                    clause.smooth = Some(value.to_ascii_lowercase());
                    index += 1;
                }
            }
            "title" => {
                if let Some(value) = tokens.get(index) {
                    clause.title = Some(unquote(value));
                    index += 1;
                }
            }
            "notitle" => clause.title = None,
            _ => {}
        }
    }
    clause
}

/// Splits on a delimiter outside quotes and parentheses, preserving order.
fn split_top_level(input: &str, delimiter: char) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0usize;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut depth = 0usize;

    for (offset, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if (single || double) && character == '\\' {
            escaped = true;
            continue;
        }
        if character == '\'' && !double {
            single = !single;
            continue;
        }
        if character == '"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        if character == delimiter && depth == 0 {
            pieces.push(&input[start..offset]);
            start = offset + character.len_utf8();
            continue;
        }
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    pieces.push(&input[start..]);
    pieces
}

/// Byte spans of whitespace-delimited tokens; quoted strings stay one token.
fn token_spans(input: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (offset, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if character == '\\' {
                escaped = true;
            } else if character == active {
                quote = None;
            }
            continue;
        }
        if character.is_whitespace() {
            if let Some(from) = start.take() {
                spans.push((from, offset));
            }
            continue;
        }
        if start.is_none() {
            start = Some(offset);
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
        }
    }
    if let Some(from) = start {
        spans.push((from, input.len()));
    }
    spans
}

fn unquote(token: &str) -> String {
    if matches!(token.as_bytes().first(), Some(b'"' | b'\''))
        && let Some((value, _)) = lex_quoted(token, 0)
    {
        return value;
    }
    token
        .trim_matches(|character| character == '"' || character == '\'')
        .to_string()
}

/// Parses the x/y fields of a `using` expression; extra fields are ignored.
pub(crate) fn parse_using(
    expr: &str,
    clause: &str,
) -> Result<(UsingField, UsingField), Diagnostic> {
    let fields = split_top_level(expr, ':');
    let x = parse_using_field(fields.first().copied().unwrap_or("1"), expr, clause)?;
    let y = parse_using_field(fields.get(1).copied().unwrap_or("2"), expr, clause)?;
    Ok((x, y))
}

fn parse_using_field(field: &str, expr: &str, clause: &str) -> Result<UsingField, Diagnostic> {
    let mut field = field.trim();
    while let Some(inner) = outer_paren_inner(field) {
        field = inner.trim();
    }
    let (negate, digits) = match field.as_bytes().first() {
        Some(b'-') => (true, &field[1..]),
        Some(b'+') => (false, &field[1..]),
        _ => (false, field),
    };
    let digits = digits.strip_prefix('$').unwrap_or(digits);
    let column = digits
        .parse::<usize>()
        .ok()
        .filter(|column| *column >= 1)
        .ok_or_else(|| using_error(expr, clause))?;
    Ok(UsingField { column, negate })
}

/// Returns the inside of a fully enclosing, balanced parenthesis pair.
fn outer_paren_inner(field: &str) -> Option<&str> {
    if !field.starts_with('(') || !field.ends_with(')') {
        return None;
    }
    let mut depth = 0usize;
    for (offset, character) in field.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return (offset + character.len_utf8() == field.len())
                        .then(|| &field[1..offset]);
                }
            }
            _ => {}
        }
    }
    None
}

fn using_error(expr: &str, clause: &str) -> Diagnostic {
    Diagnostic::new(
        "source.gnu-using",
        Severity::Error,
        "gnu",
        format!(
            "clause `{clause}`: unsupported `using` expression `{expr}`; only signed column references are admitted"
        ),
    )
}

/// Parses `point:block:start_point:start_block:end_point:end_block`.
pub(crate) fn parse_every(raw: &str, clause: &str) -> Result<Every, Diagnostic> {
    let fields: Vec<&str> = raw.splitn(6, ':').collect();
    let point_incr = every_value(&fields, 0, 1, raw, clause)?;
    let block_incr = every_value(&fields, 1, 1, raw, clause)?;
    if point_incr == 0 || block_incr == 0 {
        return Err(Diagnostic::new(
            "source.gnu-every",
            Severity::Error,
            "gnu",
            format!("clause `{clause}`: `every` increment must be positive in `{raw}`"),
        ));
    }
    let start_point = every_value(&fields, 2, 1, raw, clause)?;
    let start_block = every_value(&fields, 3, 0, raw, clause)?;
    let end_point = every_end(&fields, 4, raw, clause)?;
    let end_block = every_end(&fields, 5, raw, clause)?;
    Ok(Every {
        point_incr,
        block_incr,
        start_point,
        start_block,
        end_point,
        end_block,
    })
}

fn every_value(
    fields: &[&str],
    index: usize,
    default: usize,
    raw: &str,
    clause: &str,
) -> Result<usize, Diagnostic> {
    let field = fields.get(index).copied().unwrap_or("").trim();
    if field.is_empty() {
        return Ok(default);
    }
    field
        .parse::<usize>()
        .map_err(|_| every_error(field, raw, clause))
}

fn every_end(
    fields: &[&str],
    index: usize,
    raw: &str,
    clause: &str,
) -> Result<Option<usize>, Diagnostic> {
    let field = fields.get(index).copied().unwrap_or("").trim();
    if field.is_empty() {
        return Ok(None);
    }
    every_value(fields, index, 0, raw, clause).map(Some)
}

fn every_error(field: &str, raw: &str, clause: &str) -> Diagnostic {
    Diagnostic::new(
        "source.gnu-every",
        Severity::Error,
        "gnu",
        format!("clause `{clause}`: invalid `every` field `{field}` in `{raw}`"),
    )
}

#[cfg(test)]
mod tests {
    use super::{Every, UsingField, parse_every, parse_using, split_clauses};

    #[test]
    fn splits_clauses_outside_quotes_and_parens() {
        let clauses = split_clauses(
            "\"a,b\" using 1:2 title \"x, (y)\" with lines, 2 using (-$3):(-$3) every :::1::2 lc rgb \"#ff0014\" notitle",
        );
        assert_eq!(clauses.len(), 2);
        assert_eq!(clauses[0].source, "a,b");
        assert_eq!(clauses[0].using.as_deref(), Some("1:2"));
        assert_eq!(clauses[0].title.as_deref(), Some("x, (y)"));
        assert_eq!(clauses[0].with.as_deref(), Some("lines"));
        assert_eq!(clauses[1].source, "2");
        assert_eq!(clauses[1].using.as_deref(), Some("(-$3):(-$3)"));
        assert_eq!(clauses[1].every.as_deref(), Some(":::1::2"));
        assert_eq!(clauses[1].linecolor.as_deref(), Some("#ff0014"));
        assert_eq!(clauses[1].title, None);
    }

    #[test]
    fn title_keeps_inner_spaces_and_unescapes_quotes() {
        let clauses = split_clauses("data title \" S.21 Meas.\\\"x\\\"\" with lines");
        assert_eq!(clauses[0].title.as_deref(), Some(" S.21 Meas.\"x\""));
        let clauses = split_clauses("data title \" A \" notitle");
        assert_eq!(clauses[0].title, None);
    }

    #[test]
    fn using_accepts_signed_columns_and_parens() {
        assert_eq!(
            parse_using("1:2", "c").unwrap(),
            (
                UsingField {
                    column: 1,
                    negate: false
                },
                UsingField {
                    column: 2,
                    negate: false
                }
            )
        );
        assert_eq!(
            parse_using("-$3:(-$3)", "c").unwrap(),
            (
                UsingField {
                    column: 3,
                    negate: true
                },
                UsingField {
                    column: 3,
                    negate: true
                }
            )
        );
        assert_eq!(
            parse_using("($3):(+1)", "c").unwrap(),
            (
                UsingField {
                    column: 3,
                    negate: false
                },
                UsingField {
                    column: 1,
                    negate: false
                }
            )
        );
        assert_eq!(
            parse_using("2", "c").unwrap(),
            (
                UsingField {
                    column: 2,
                    negate: false
                },
                UsingField {
                    column: 2,
                    negate: false
                }
            )
        );
        let clauses = split_clauses("data");
        assert_eq!(clauses[0].using, None); // callers default to 1:2
    }

    #[test]
    fn using_rejects_expressions_with_a_named_diagnostic() {
        for expression in [
            "$1+$2",
            "(gauss($1, mean, stddev))",
            "($3==1 ? $2 : NaN)",
            "col1:2",
            "",
        ] {
            let error = parse_using(expression, "data using ...").expect_err(expression);
            assert_eq!(error.code, "source.gnu-using");
            assert!(error.message.contains(expression), "{}", error.message);
        }
        let error = parse_using("1:$0", "data").expect_err("zero column");
        assert_eq!(error.code, "source.gnu-using");
    }

    #[test]
    fn every_reads_six_fields_with_block_ranges() {
        let every = parse_every(":::0::0", "c").unwrap();
        assert_eq!(every.start_block, 0);
        assert_eq!(every.end_block, Some(0));
        assert_eq!(every.point_incr, 1);
        assert_eq!(every.start_point, 1);
        let every = parse_every(":::1::2", "c").unwrap();
        assert_eq!((every.start_block, every.end_block), (1, Some(2)));
        let every = parse_every("1:1:2:1:5:2", "c").unwrap();
        assert_eq!(
            every,
            Every {
                point_incr: 1,
                block_incr: 1,
                start_point: 2,
                start_block: 1,
                end_point: Some(5),
                end_block: Some(2),
            }
        );
        // Explicit zero increments are invalid.
        let error = parse_every("0:0:2:1:5:2", "c").unwrap_err();
        assert_eq!(error.code, "source.gnu-every");
        let error = parse_every("::x", "c").unwrap_err();
        assert_eq!(error.code, "source.gnu-every");
    }

    #[test]
    fn reads_keyword_aliases_case_insensitively_and_ignores_malformed_numbers() {
        let clauses =
            split_clauses("data USING 3:4 LS 2 PT -1 LT 5 WITH POINTS SMOOTH UNIQUE TITLE bare");
        assert_eq!(clauses[0].using.as_deref(), Some("3:4"));
        assert_eq!(clauses[0].linestyle, Some(2));
        assert_eq!(clauses[0].pointtype, Some(-1));
        assert_eq!(clauses[0].with.as_deref(), Some("points"));
        assert_eq!(clauses[0].smooth.as_deref(), Some("unique"));
        assert_eq!(clauses[0].title.as_deref(), Some("bare"));

        let clauses = split_clauses("data ls x pt y");
        assert_eq!(clauses[0].linestyle, None);
        assert_eq!(clauses[0].pointtype, None);

        let clauses = split_clauses("data title first Title \"second\" notitle");
        assert_eq!(clauses[0].title, None);
    }
}
