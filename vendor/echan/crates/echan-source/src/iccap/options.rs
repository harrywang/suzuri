// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Attribute view of an `.mdm` block: report type, axes, ranges, title,
//! limit, gauss and freq.
//!
//! Mirrors `mdm_parse_range`, `mdm_parse_bool`, `mdm_split_list` and the
//! `Report_Type` dispatch (`echarts.lua:4041-4158`). Only the spellings the
//! Lua reads are accepted; there is no `X`/`Y` alias.

use echan_model::{Diagnostic, Severity};

use crate::attributes::Attributes;

/// The five admitted report types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportType {
    XyGraph,
    Smith,
    Polar,
    RiGraph,
    Histogram,
}

/// One axis scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisType {
    Linear,
    Log10,
    Db,
}

impl AxisType {
    /// Reads the Lua's uppercase values; an unknown value is linear.
    fn parse(text: &str) -> Self {
        match text.to_ascii_uppercase().as_str() {
            "LOG10" => Self::Log10,
            "DB" => Self::Db,
            _ => Self::Linear,
        }
    }
}

/// Borrowed view of a block's attributes.
pub struct Options<'a> {
    attributes: &'a Attributes,
}

impl<'a> Options<'a> {
    pub fn new(attributes: &'a Attributes) -> Self {
        Self { attributes }
    }

    fn get_any(&self, keys: &[&str]) -> Option<&'a str> {
        keys.iter().find_map(|key| self.attributes.get(key))
    }

    /// The report type, defaulting to `XY_GRAPH`.
    pub fn report_type(&self) -> Result<ReportType, Diagnostic> {
        let text = self
            .get_any(&["Report_Type", "report_type"])
            .unwrap_or("XY_GRAPH");
        match text.to_ascii_uppercase().as_str() {
            "XY_GRAPH" => Ok(ReportType::XyGraph),
            "SMITH_PLOT" => Ok(ReportType::Smith),
            "POLAR_PLOT" => Ok(ReportType::Polar),
            "RI_GRAPH" => Ok(ReportType::RiGraph),
            "HISTOGRAM" => Ok(ReportType::Histogram),
            other => Err(Diagnostic::new(
                "source.mdm-report-type",
                Severity::Error,
                "mdm",
                format!(
                    "Report_Type '{other}' is not supported; use one of XY_GRAPH, SMITH_PLOT, POLAR_PLOT, RI_GRAPH, HISTOGRAM"
                ),
            )),
        }
    }

    pub fn x(&self) -> Option<&'a str> {
        self.attributes.get("x")
    }

    pub fn y(&self) -> Vec<String> {
        split_list(self.attributes.get("y").unwrap_or(""))
    }

    pub fn x_axis_type(&self) -> AxisType {
        AxisType::parse(
            self.get_any(&["X_Axis_Type", "x_axis_type"])
                .unwrap_or("LINEAR"),
        )
    }

    pub fn y_axis_type(&self) -> AxisType {
        AxisType::parse(
            self.get_any(&["Y_Axis_Type", "y_axis_type"])
                .unwrap_or("LINEAR"),
        )
    }

    pub fn xrange(&self) -> Option<(f64, f64)> {
        parse_range(self.attributes.get("xrange"))
    }

    pub fn yrange(&self) -> Option<(f64, f64)> {
        parse_range(self.attributes.get("yrange"))
    }

    pub fn title(&self) -> Option<&'a str> {
        self.attributes.get("title")
    }

    /// Block limit: a positive integer count, or `None` with an `Info` note.
    pub fn limit(&self, diagnostics: &mut Vec<Diagnostic>) -> Option<usize> {
        let text = self.attributes.get("limit")?;
        let parsed = text.trim().parse::<f64>().ok();
        match parsed {
            Some(value) if value.is_finite() && value >= 1.0 => Some(value.floor() as usize),
            _ => {
                diagnostics.push(Diagnostic::new(
                    "source.mdm-limit",
                    Severity::Info,
                    "mdm",
                    format!("limit='{text}' is not a positive number; every block is kept"),
                ));
                None
            }
        }
    }

    pub fn gauss(&self) -> bool {
        parse_bool(self.attributes.get("gauss"), false)
    }

    pub fn freq(&self) -> Option<&'a str> {
        self.attributes.get("freq")
    }
}

/// `"ib, ic"` → `["ib", "ic"]`, splitting only outside parentheses.
pub fn split_list(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for character in text.chars() {
        match character {
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => {
                push_trimmed(&mut tokens, &mut current);
            }
            _ => current.push(character),
        }
    }
    push_trimmed(&mut tokens, &mut current);
    tokens
}

fn push_trimmed(tokens: &mut Vec<String>, current: &mut String) {
    let token = current.trim();
    if !token.is_empty() {
        tokens.push(token.to_string());
    }
    current.clear();
}

fn parse_range(text: Option<&str>) -> Option<(f64, f64)> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    let (min, max) = text.split_once(':')?;
    let min = parse_finite(min)?;
    let max = parse_finite(max)?;
    Some((min, max))
}

fn parse_finite(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn parse_bool(text: Option<&str>, default: bool) -> bool {
    let Some(text) = text else {
        return default;
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => true,
        "false" | "0" | "no" => false,
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use echan_model::Severity;

    use super::{AxisType, Options, ReportType, split_list};
    use crate::attributes::Attributes;

    #[test]
    fn reads_both_spellings_and_defaults() {
        let attrs =
            Attributes::parse("Report_Type=smith_plot x=ib y=\"S(1,1), S(1,2)\" yrange=\"0:2\"")
                .unwrap();
        let options = Options::new(&attrs);
        assert_eq!(options.report_type().unwrap(), ReportType::Smith);
        assert_eq!(options.y(), ["S(1,1)", "S(1,2)"]);
        assert_eq!(options.yrange(), Some((0.0, 2.0)));
        assert_eq!(
            Options::new(&Attributes::parse("").unwrap())
                .report_type()
                .unwrap(),
            ReportType::XyGraph
        );
    }

    #[test]
    fn an_unknown_report_type_names_the_five() {
        let attrs = Attributes::parse("report_type=pie").unwrap();
        let error = Options::new(&attrs).report_type().expect_err("unknown");
        assert_eq!(error.code, "source.mdm-report-type");
        assert_eq!(error.severity, Severity::Error);
        for name in [
            "XY_GRAPH",
            "SMITH_PLOT",
            "POLAR_PLOT",
            "RI_GRAPH",
            "HISTOGRAM",
        ] {
            assert!(error.message.contains(name), "{name}: {}", error.message);
        }
    }

    #[test]
    fn a_non_numeric_limit_is_ignored_with_an_info_diagnostic() {
        let attrs = Attributes::parse("limit=lots").unwrap();
        let mut diagnostics = Vec::new();
        assert_eq!(Options::new(&attrs).limit(&mut diagnostics), None);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "source.mdm-limit");
        assert_eq!(diagnostics[0].severity, Severity::Info);
    }

    #[test]
    fn ranges_follow_the_lua_grammar() {
        let parse = |text: &str| {
            Options::new(&Attributes::parse(&format!("xrange=\"{text}\"")).unwrap()).xrange()
        };
        assert_eq!(parse("1e3:2e3"), Some((1e3, 2e3)));
        assert_eq!(parse("-1:2.5"), Some((-1.0, 2.5)));
        assert_eq!(parse("1:2:3"), None);
        assert_eq!(parse("a:b"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn booleans_follow_the_lua() {
        let gauss = |text: &str| {
            Options::new(&Attributes::parse(&format!("gauss=\"{text}\"")).unwrap()).gauss()
        };
        assert!(gauss("yes"));
        assert!(gauss("TRUE"));
        assert!(gauss("1"));
        assert!(!gauss("0"));
        assert!(!gauss("false"));
        assert!(!gauss("maybe"));
        assert!(!Options::new(&Attributes::parse("").unwrap()).gauss());
    }

    #[test]
    fn limits_truncate_only_positive_values() {
        let limit = |text: &str| {
            let attrs = Attributes::parse(&format!("limit={text}")).unwrap();
            Options::new(&attrs).limit(&mut Vec::new())
        };
        assert_eq!(limit("2"), Some(2));
        assert_eq!(limit("2.9"), Some(2));
        assert_eq!(limit("0"), None);
        assert_eq!(limit("-1"), None);
    }

    #[test]
    fn split_list_keeps_parentheses_whole() {
        assert_eq!(split_list("S(1,1), S(2,2)"), ["S(1,1)", "S(2,2)"]);
        assert_eq!(split_list(" a , b "), ["a", "b"]);
        assert_eq!(split_list("ic"), ["ic"]);
        assert!(split_list("").is_empty());
        assert!(split_list(" , ").is_empty());
    }

    #[test]
    fn axis_types_are_case_insensitive_and_unknown_is_linear() {
        let axis = |text: &str| {
            Options::new(&Attributes::parse(&format!("Y_Axis_Type=\"{text}\"")).unwrap())
                .y_axis_type()
        };
        assert_eq!(axis("log10"), AxisType::Log10);
        assert_eq!(axis("DB"), AxisType::Db);
        assert_eq!(axis("weird"), AxisType::Linear);
    }

    #[test]
    fn reads_the_lowercase_axis_and_report_spellings() {
        let attrs = Attributes::parse("report_type=HISTOGRAM y_axis_type=db gauss=true").unwrap();
        let options = Options::new(&attrs);
        assert_eq!(options.report_type().unwrap(), ReportType::Histogram);
        assert_eq!(options.y_axis_type(), AxisType::Db);
    }

    #[test]
    fn passes_through_the_plain_attributes() {
        let attrs = Attributes::parse("x=ib y=ic title=\"Ic(Vc)\" freq=\"0.5,1\"").unwrap();
        let options = Options::new(&attrs);
        assert_eq!(options.x(), Some("ib"));
        assert_eq!(options.y(), ["ic"]);
        assert_eq!(options.title(), Some("Ic(Vc)"));
        assert_eq!(options.freq(), Some("0.5,1"));
        assert_eq!(options.xrange(), None);
    }
}
