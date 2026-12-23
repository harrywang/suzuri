// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! String formatter grammar from `README.md` §3 N2, extended with `{value}`
//! for axis labels (D7).
//!
//! JavaScript function formatters never reach this module: they are rejected by
//! [`crate::ingest`] with a JSON path. Only literal text and the documented
//! placeholders are admitted.

/// One piece of a parsed formatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Literal(String),
    /// `{a}` — series name.
    SeriesName,
    /// `{b}` — data name.
    DataName,
    /// `{c}` — data value.
    Value,
    /// `{d}` — percentage.
    Percent,
}

/// Values available while rendering a formatter.
#[derive(Debug, Clone, Copy, Default)]
pub struct FormatterContext<'a> {
    pub series_name: &'a str,
    pub data_name: &'a str,
    pub value: &'a str,
    pub percent: &'a str,
}

/// Parse a formatter string. Unknown placeholders are rejected so the caller can
/// fall back to default formatting with a diagnostic.
pub fn parse_formatter(input: &str) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                let mut token = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    token.push(next);
                }
                if !closed {
                    return Err(format!("unterminated placeholder in {input:?}"));
                }
                if !literal.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut literal)));
                }
                match token.as_str() {
                    "a" => parts.push(Part::SeriesName),
                    "b" => parts.push(Part::DataName),
                    "c" | "value" => parts.push(Part::Value),
                    "d" => parts.push(Part::Percent),
                    other => {
                        return Err(format!(
                            "unknown placeholder {{{other}}}; admitted placeholders are \
                             {{a}}, {{b}}, {{c}}, {{d}}, {{value}}"
                        ));
                    }
                }
            }
            '}' => return Err(format!("unmatched '}}' in {input:?}")),
            other => literal.push(other),
        }
    }

    if !literal.is_empty() {
        parts.push(Part::Literal(literal));
    }
    Ok(parts)
}

/// Render parsed parts with the supplied context.
pub fn render_formatter(parts: &[Part], context: &FormatterContext<'_>) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Literal(text) => out.push_str(text),
            Part::SeriesName => out.push_str(context.series_name),
            Part::DataName => out.push_str(context.data_name),
            Part::Value => out.push_str(context.value),
            Part::Percent => out.push_str(context.percent),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_axis_suffix() {
        let parts = parse_formatter("{value}°").unwrap();
        assert_eq!(parts, vec![Part::Value, Part::Literal("°".to_string())]);
    }

    #[test]
    fn parses_series_template() {
        let parts = parse_formatter("{b}: {c}").unwrap();
        assert_eq!(
            parts,
            vec![Part::DataName, Part::Literal(": ".to_string()), Part::Value]
        );
    }

    #[test]
    fn rejects_unknown_placeholder() {
        assert!(parse_formatter("{x}").is_err());
        assert!(parse_formatter("{a").is_err());
        assert!(parse_formatter("a}").is_err());
    }

    #[test]
    fn renders_context() {
        let parts = parse_formatter("{a}/{b}/{c}/{d}").unwrap();
        let context = FormatterContext {
            series_name: "s",
            data_name: "d",
            value: "42",
            percent: "10%",
        };
        assert_eq!(render_formatter(&parts, &context), "s/d/42/10%");
    }
}
