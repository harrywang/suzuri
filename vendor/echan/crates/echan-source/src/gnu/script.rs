// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Gnuplot script command parser.

use std::collections::BTreeMap;

use echan_model::{Diagnostic, Severity};

use crate::gnu::clause::{PlotClause, split_clauses};
use crate::gnu::data::{MAX_GNU_CLAUSES, is_data_line, parse_blocks};

/// Raw range bounds from `set xrange`/`set yrange`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RangeSpec {
    pub min: Option<String>,
    pub max: Option<String>,
}

/// Line style from `set style line N`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LineStyle {
    pub linetype: Option<u32>,
    pub width: Option<f64>,
    pub color: Option<String>,
    pub pointtype: Option<i32>,
    pub with: Option<String>,
}

/// The last `plot` command in a script.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlotCommand {
    pub clauses: Vec<PlotClause>,
    pub inline_blocks: Vec<Vec<Vec<Vec<Option<f64>>>>>,
}

/// Script directives, variables, styles and the final plot command.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Script {
    pub title: String,
    pub xlabel: String,
    pub ylabel: String,
    pub xrange: Option<RangeSpec>,
    pub yrange: Option<RangeSpec>,
    pub logscale_x: bool,
    pub logscale_y: bool,
    pub grid: bool,
    pub polar: bool,
    pub key: bool,
    pub data_style: String,
    pub separator: Option<char>,
    pub commentschars: Option<String>,
    pub variables: Vec<(String, String)>,
    pub styles: BTreeMap<u32, LineStyle>,
    pub plot: Option<PlotCommand>,
    pub splot: bool,
}

impl Script {
    fn defaults() -> Self {
        Self {
            title: String::new(),
            xlabel: String::new(),
            ylabel: String::new(),
            xrange: None,
            yrange: None,
            logscale_x: false,
            logscale_y: false,
            grid: false,
            polar: false,
            key: true,
            data_style: "lines".to_string(),
            separator: None,
            commentschars: None,
            variables: Vec::new(),
            styles: BTreeMap::new(),
            plot: None,
            splot: false,
        }
    }

    /// Last assignment to `name`.
    pub(crate) fn variable(&self, name: &str) -> Option<&str> {
        self.variables
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Basename of the first self-file variable ending in `.gnu`.
    pub(crate) fn self_basename(&self) -> Option<String> {
        for (index, (name, value)) in self.variables.iter().enumerate() {
            if self.variables[index + 1..]
                .iter()
                .any(|(later, _)| later == name)
            {
                continue;
            }
            if name.to_ascii_lowercase().contains("filename")
                && value.to_ascii_lowercase().ends_with(".gnu")
            {
                return Some(
                    value
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(value)
                        .to_string(),
                );
            }
        }
        None
    }
}

/// Parses Gnuplot script text into directives and the final plot command.
pub(crate) fn parse(text: &str) -> Result<(Script, Vec<Diagnostic>), Diagnostic> {
    let lines = logical_lines(text);
    let mut script = Script::defaults();
    let mut diagnostics = Vec::new();
    let mut index = 0usize;

    while index < lines.len() {
        let line = &lines[index];
        if line.is_empty() {
            index += 1;
            continue;
        }
        if is_data_line(line, script.separator, script.commentschars.as_deref()) {
            index += 1;
            continue;
        }
        let (word, rest) = first_word(line);
        match word.to_ascii_lowercase().as_str() {
            "exit" => break,
            "splot" => {
                script.splot = true;
                break;
            }
            "set" => {
                parse_set(rest, &mut script);
                index += 1;
            }
            "plot" => {
                let mut clauses = split_clauses(rest);
                // Single owner of the plot-clause cap (`MAX_GNU_CLAUSES`):
                // builders only ever see a plot already within the limit.
                if clauses.len() > MAX_GNU_CLAUSES {
                    return Err(Diagnostic::new(
                        "source.gnu-too-many",
                        Severity::Error,
                        "gnu",
                        format!(
                            "plot command has {} clauses; the limit is {MAX_GNU_CLAUSES}",
                            clauses.len()
                        ),
                    ));
                }
                let mut inline_blocks = Vec::new();
                index += 1;
                for clause in &mut clauses {
                    if clause.source == "-" {
                        let start = index;
                        while index < lines.len() {
                            let line = &lines[index];
                            if line == "e" || line == "E" || is_command_line(line) {
                                break;
                            }
                            index += 1;
                        }
                        let data_text = lines[start..index].join("\n");
                        if index < lines.len() && (lines[index] == "e" || lines[index] == "E") {
                            index += 1;
                        }
                        let blocks = parse_blocks(
                            &data_text,
                            script.separator,
                            script.commentschars.as_deref(),
                            &mut diagnostics,
                        )?;
                        clause.inline_index = Some(inline_blocks.len());
                        inline_blocks.push(blocks);
                    }
                }
                script.plot = Some(PlotCommand {
                    clauses,
                    inline_blocks,
                });
            }
            _ => {
                if let Some((name, value)) = parse_variable(line) {
                    script.variables.push((name, value));
                }
                index += 1;
            }
        }
    }
    Ok((script, diagnostics))
}

fn logical_lines(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut joined = String::with_capacity(normalized.len());
    let mut chars = normalized.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\\' && chars.peek() == Some(&'\n') {
            chars.next();
            while chars.peek().is_some_and(|next| next.is_whitespace()) {
                chars.next();
            }
            joined.push(' ');
        } else {
            joined.push(character);
        }
    }
    let mut lines = Vec::new();
    for line in joined.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.is_empty() {
            // Keep blank lines so inline `-` data slices retain block
            // separators; the command walker skips them.
            lines.push(String::new());
        } else {
            lines.push(trimmed.to_string());
        }
    }
    lines
}

/// Parses a quoted string starting at `start`; returns its unescaped content
/// and the byte index after the closing quote.
pub(crate) fn lex_quoted(input: &str, start: usize) -> Option<(String, usize)> {
    let rest = input.get(start..)?;
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let content_start = start + quote.len_utf8();
    let mut value = String::new();
    let mut chars = input.get(content_start..)?.char_indices();
    while let Some((offset, character)) = chars.next() {
        if character == '\\' {
            if let Some((_, escaped)) = chars.next() {
                if escaped == '"' || escaped == '\'' || escaped == '\\' {
                    value.push(escaped);
                } else {
                    value.push('\\');
                    value.push(escaped);
                }
            } else {
                value.push('\\');
            }
        } else if character == quote {
            let end = content_start + offset + character.len_utf8();
            return Some((value, end));
        } else {
            value.push(character);
        }
    }
    None
}

fn first_word(line: &str) -> (&str, &str) {
    let trimmed = line.trim_start();
    match trimmed.find(char::is_whitespace) {
        Some(end) => (&trimmed[..end], trimmed[end..].trim()),
        None => (trimmed, ""),
    }
}

fn is_command_line(line: &str) -> bool {
    let (word, _) = first_word(line);
    matches!(
        word.to_ascii_lowercase().as_str(),
        "exit" | "splot" | "set" | "plot"
    )
}

fn parse_brackets(rest: &str) -> Option<RangeSpec> {
    let rest = rest.trim_start();
    if !rest.starts_with('[') {
        return None;
    }
    let inner = &rest[1..];
    let close = find_closing_bracket(inner)?;
    let content = &inner[..close];
    let (min, max) = split_bound(content)?;
    Some(RangeSpec {
        min: bound(min),
        max: bound(max),
    })
}

fn find_closing_bracket(input: &str) -> Option<usize> {
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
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
        if character == ']' && !single && !double {
            return Some(offset);
        }
    }
    None
}

fn split_bound(content: &str) -> Option<(&str, &str)> {
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for (offset, character) in content.char_indices() {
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
        if character == ':' && !single && !double {
            return Some((&content[..offset], &content[offset + 1..]));
        }
    }
    None
}

fn bound(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_set(rest: &str, script: &mut Script) {
    let (keyword, rest) = first_word(rest);
    match keyword.to_ascii_lowercase().as_str() {
        "title" => {
            if let Some((value, _)) = lex_quoted(rest, 0) {
                script.title = value;
            }
        }
        "xlabel" => {
            if let Some(value) = first_label(rest) {
                script.xlabel = value;
            }
        }
        "ylabel" => {
            if let Some(value) = first_label(rest) {
                script.ylabel = value;
            }
        }
        "xrange" => {
            if let Some(range) = parse_brackets(rest) {
                script.xrange = Some(range);
            }
        }
        "yrange" => {
            if let Some(range) = parse_brackets(rest) {
                script.yrange = Some(range);
            }
        }
        "logscale" => {
            let (token, _) = first_word(rest);
            if token.is_empty() {
                script.logscale_x = true;
                script.logscale_y = true;
            } else {
                let token = token.to_ascii_lowercase();
                if token.contains('x') {
                    script.logscale_x = true;
                }
                if token.contains('y') {
                    script.logscale_y = true;
                }
            }
        }
        "grid" => {
            script.grid = true;
            if rest
                .split_whitespace()
                .any(|token| token.eq_ignore_ascii_case("polar"))
            {
                script.polar = true;
            }
        }
        "key" => {
            let (token, _) = first_word(rest);
            script.key = !token.eq_ignore_ascii_case("off");
        }
        "nokey" => script.key = false,
        "datafile" => parse_set_datafile(rest, script),
        "style" => parse_set_style(rest, script),
        _ => {}
    }
}

fn first_label(rest: &str) -> Option<String> {
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    if (rest.starts_with('"') || rest.starts_with('\''))
        && let Some((value, _)) = lex_quoted(rest, 0)
    {
        return Some(value);
    }
    let token = rest.split_whitespace().next()?;
    Some(
        token
            .trim_matches(|character| character == '"' || character == '\'')
            .to_string(),
    )
}

fn parse_set_datafile(rest: &str, script: &mut Script) {
    let (keyword, rest) = first_word(rest);
    match keyword.to_ascii_lowercase().as_str() {
        "commentschars" => {
            let rest = rest.trim_start();
            if let Some((value, _)) = lex_quoted(rest, 0) {
                script.commentschars = Some(value);
            }
        }
        "separator" => {
            let rest = rest.trim_start();
            if rest.is_empty() {
                return;
            }
            if (rest.starts_with('"') || rest.starts_with('\''))
                && let Some((value, _)) = lex_quoted(rest, 0)
            {
                if let Some(character) = value.chars().next() {
                    script.separator = Some(character);
                }
                return;
            }
            let (token, _) = first_word(rest);
            if token.eq_ignore_ascii_case("comma") {
                script.separator = Some(',');
            } else if token.eq_ignore_ascii_case("whitespace") {
                script.separator = None;
            } else if let Some(character) = token.chars().next() {
                script.separator = Some(character);
            }
        }
        _ => {}
    }
}

fn parse_set_style(rest: &str, script: &mut Script) {
    let (kind, rest) = first_word(rest);
    match kind.to_ascii_lowercase().as_str() {
        "data" => {
            let (style, _) = first_word(rest);
            if !style.is_empty() {
                script.data_style = style.to_ascii_lowercase();
            }
        }
        "line" => parse_style_line(rest, script),
        _ => {}
    }
}

fn parse_style_line(rest: &str, script: &mut Script) {
    let tokens = tokenize(rest);
    let Some((number_token, tail)) = tokens.split_first() else {
        return;
    };
    let Ok(number) = number_token.parse::<u32>() else {
        return;
    };
    let mut style = LineStyle {
        linetype: None,
        width: None,
        color: None,
        pointtype: None,
        with: None,
    };
    let mut index = 0usize;
    while index < tail.len() {
        let key = tail[index].to_ascii_lowercase();
        index += 1;
        match key.as_str() {
            "linetype" | "lt" => {
                if let Some(value) = tail.get(index).and_then(|token| token.parse::<u32>().ok()) {
                    style.linetype = Some(value);
                    index += 1;
                }
            }
            "lw" => {
                if let Some(value) = tail.get(index).and_then(|token| token.parse::<f64>().ok()) {
                    style.width = Some(value);
                    index += 1;
                }
            }
            "lc" | "linecolor" => {
                if tail
                    .get(index)
                    .is_some_and(|token| token.eq_ignore_ascii_case("rgb"))
                {
                    index += 1;
                }
                if let Some(token) = tail.get(index) {
                    style.color = Some(quoted_or_raw(token));
                    index += 1;
                }
            }
            "pt" | "pointtype" => {
                if let Some(value) = tail.get(index).and_then(|token| token.parse::<i32>().ok()) {
                    style.pointtype = Some(value);
                    index += 1;
                }
            }
            "with" => {
                if let Some(token) = tail.get(index) {
                    style.with = Some(token.to_ascii_lowercase());
                    index += 1;
                }
            }
            _ => {}
        }
    }
    script.styles.insert(number, style);
}

fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in input.chars() {
        if let Some(active) = quote {
            current.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == active {
                quote = None;
            }
            continue;
        }
        if character.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(character);
        if character == '"' || character == '\'' {
            quote = Some(character);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn quoted_or_raw(token: &str) -> String {
    if (token.starts_with('"') || token.starts_with('\''))
        && let Some((value, _)) = lex_quoted(token, 0)
    {
        return value;
    }
    token
        .trim_matches(|character| character == '"' || character == '\'')
        .to_string()
}

fn parse_variable(line: &str) -> Option<(String, String)> {
    let (left, right) = line.split_once('=')?;
    let name = left.trim();
    if !is_identifier(name) {
        return None;
    }
    let right = right.trim_start();
    if right.is_empty() {
        return None;
    }
    if (right.starts_with('"') || right.starts_with('\''))
        && let Some((value, _)) = lex_quoted(right, 0)
    {
        return Some((name.to_string(), value));
    }
    let token = right.split_whitespace().next()?;
    let value = token.split('#').next().unwrap_or("");
    Some((name.to_string(), value.to_string()))
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[cfg(test)]
mod tests {
    use super::{LineStyle, RangeSpec, parse};

    #[test]
    fn joins_continuations_drops_comments_and_reads_quoted_title() {
        let (script, diagnostics) =
            parse("# header\nset title \"Measured\"\nplot \\\n  1 \\\n  with lines\n")
                .expect("parse");
        assert!(diagnostics.is_empty());
        assert_eq!(script.title, "Measured");
        let plot = script.plot.expect("plot");
        assert_eq!(plot.clauses.len(), 1);
    }

    #[test]
    fn ignores_sprintf_title_and_titleless_functions() {
        let (script, _) = parse(
            "set title sprintf(\"%d\", 3)\nlu(t) = cos(2*pi*t)\nset xlabel \"f (GHz)\"\nset ylabel f\n",
        )
        .expect("parse");
        assert_eq!(script.title, "");
        assert_eq!(script.xlabel, "f (GHz)");
        assert_eq!(script.ylabel, "f");
        assert!(script.variables.is_empty());
    }

    #[test]
    fn reads_variables_last_assignment_wins() {
        let (script, _) =
            parse("datafilename = \"a.gnu\"\ndatafilename = \"b.gnu\"\nx = 1\nlu(t) = 2\n")
                .expect("parse");
        assert_eq!(script.variable("datafilename"), Some("b.gnu"));
        assert_eq!(script.variable("x"), Some("1"));
        assert_eq!(script.variable("lu"), None);
        assert_eq!(script.self_basename().as_deref(), Some("b.gnu"));
    }

    #[test]
    fn parses_ranges_logscale_grid_polar_and_key() {
        let (script, _) = parse(
            "set xrange [-1:5]\nset yrange [*:10*]\nset logscale xy\nset grid polar\nset key off\n",
        )
        .expect("parse");
        assert_eq!(
            script.xrange,
            Some(RangeSpec {
                min: Some("-1".into()),
                max: Some("5".into())
            })
        );
        assert_eq!(
            script.yrange,
            Some(RangeSpec {
                min: None,
                max: Some("10*".into())
            })
        );
        assert!(script.logscale_x && script.logscale_y);
        assert!(script.grid && script.polar);
        assert!(!script.key);
        let (script, _) = parse("set nokey\nset logscale\nset grid\n").expect("parse");
        assert!(
            !script.key && script.logscale_x && script.logscale_y && script.grid && !script.polar
        );
        let (script, _) = parse("set key\n").expect("parse");
        assert!(script.key);
    }

    #[test]
    fn parses_datafile_commentschars_escapes_and_separator() {
        let (script, _) =
            parse("set datafile commentschars \"#\\\"'\"\nset datafile separator comma\n")
                .expect("parse");
        assert_eq!(script.commentschars.as_deref(), Some("#\"'"));
        assert_eq!(script.separator, Some(','));
        let (script, _) = parse("set datafile separator \";\"\n").expect("parse");
        assert_eq!(script.separator, Some(';'));
        let (script, _) = parse("set datafile separator whitespace\n").expect("parse");
        assert_eq!(script.separator, None);
    }

    #[test]
    fn parses_style_data_and_style_line() {
        let (script, _) = parse(
            "set style data points\nset style line 3 linetype 1 lw 2 lc rgb \"#ff0014\" pt 7 with lines\n",
        )
        .expect("parse");
        assert_eq!(script.data_style, "points");
        assert_eq!(
            script.styles.get(&3),
            Some(&LineStyle {
                linetype: Some(1),
                width: Some(2.0),
                color: Some("#ff0014".into()),
                pointtype: Some(7),
                with: Some("lines".into()),
            })
        );
    }

    #[test]
    fn exit_stops_commands_and_splot_is_flagged() {
        let (script, _) = parse("set title \"A\"\nexit\nset title \"B\"\n").expect("parse");
        assert_eq!(script.title, "A");
        let (script, _) = parse("splot 'x.dat'\nset title \"B\"\n").expect("parse");
        assert!(script.splot);
        assert_eq!(script.title, "");
    }

    #[test]
    fn last_plot_wins() {
        let (script, _) = parse("plot 1\nplot 2\n").expect("parse");
        let plot = script.plot.expect("plot");
        assert_eq!(plot.clauses.len(), 1);
        assert_eq!(plot.clauses[0].source, "2");
    }

    #[test]
    fn inline_dash_preserves_blank_separated_blocks() {
        let (script, diagnostics) =
            parse("plot '-' with lines\n1 2\n3 4\n\n5 6\n7 8\ne\nset title \"After\"\n")
                .expect("parse");
        assert!(diagnostics.is_empty());
        assert_eq!(script.title, "After");
        let plot = script.plot.expect("plot");
        assert_eq!(plot.clauses.len(), 1);
        assert_eq!(plot.clauses[0].source, "-");
        assert_eq!(plot.clauses[0].inline_index, Some(0));
        assert_eq!(plot.inline_blocks.len(), 1);
        assert_eq!(
            plot.inline_blocks[0],
            vec![
                vec![vec![Some(1.0), Some(2.0)], vec![Some(3.0), Some(4.0)],],
                vec![vec![Some(5.0), Some(6.0)], vec![Some(7.0), Some(8.0)],],
            ]
        );
    }

    #[test]
    fn inline_dash_assigns_indices_keeps_missing_cells_and_uses_uppercase_e() {
        let (script, diagnostics) =
            parse("plot '-' with lines, 1, '-' with points\n1 2\ne\n3 4\n5 bad 6\ne 1\n7 8\nE\n")
                .expect("parse");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "source.gnu-rows");
        let plot = script.plot.expect("plot");
        assert_eq!(plot.clauses.len(), 3);
        assert_eq!(plot.clauses[0].source, "-");
        assert_eq!(plot.clauses[0].inline_index, Some(0));
        assert_eq!(plot.clauses[1].source, "1");
        assert_eq!(plot.clauses[1].inline_index, None);
        assert_eq!(plot.clauses[2].source, "-");
        assert_eq!(plot.clauses[2].inline_index, Some(1));
        assert_eq!(plot.inline_blocks.len(), 2);
        assert_eq!(
            plot.inline_blocks[0],
            vec![vec![vec![Some(1.0), Some(2.0)]]]
        );
        assert_eq!(
            plot.inline_blocks[1],
            vec![vec![
                vec![Some(3.0), Some(4.0)],
                vec![Some(5.0), None, Some(6.0)],
                vec![Some(7.0), Some(8.0)],
            ]]
        );
    }

    #[test]
    fn inline_dash_terminator_leaves_following_set_and_plot_commands() {
        let (script, _) =
            parse("plot '-' with lines\n1 2\nE\nset title \"After\"\nset xlabel \"x\"\nplot 9\n")
                .expect("parse");
        assert_eq!(script.title, "After");
        assert_eq!(script.xlabel, "x");
        let plot = script.plot.expect("plot");
        assert_eq!(plot.clauses.len(), 1);
        assert_eq!(plot.clauses[0].source, "9");
        assert!(plot.inline_blocks.is_empty());
    }

    #[test]
    fn inline_dash_without_terminator_leaves_following_commands() {
        let (script, _) =
            parse("plot '-' with lines\n1 2\nset title \"After\"\nplot 9\n").expect("parse");
        assert_eq!(script.title, "After");
        let plot = script.plot.expect("plot");
        assert_eq!(plot.clauses[0].source, "9");
        assert!(plot.inline_blocks.is_empty());
    }
}
