// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Smith gnuplot builder.
//!
//! Semantics mirror the Lua filter's Smith branch
//! (`../mars-doc/md2slides/lua/echarts.lua`: `is_smith` branch building on
//! `SMITH_BASE`). The bundled template supplies the grid, axes and labels;
//! data clauses append `(Re, Im)` series after the template series.
//! `set title` and `set style line` are not applied in this branch.

use echan_model::{Diagnostic, Severity};
use serde_json::{Number, Value, json};

use crate::SmithBase;
use crate::gnu::clause::{self, UsingField};
use crate::gnu::data::{self, DataContext};
use crate::gnu::script::Script;
use crate::gnu::style;
use crate::palette::color;

pub(crate) fn build(
    script: &Script,
    context: &DataContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let plot = script
        .plot
        .as_ref()
        .ok_or_else(|| gnu_err("source.gnu-parse", "no plot command in the script"))?;

    let mut option = SmithBase::new().with_title("Smith Chart");
    let mut legends: Vec<String> = Vec::new();
    let mut data_series: Vec<Value> = Vec::new();

    for (idx0, clause) in plot.clauses.iter().enumerate() {
        let idx = idx0 + 1;
        // Parametric grid helpers (e.g. `cu(t,0.5)`) are skipped silently:
        // the template already carries the Smith grid.
        if clause.source.contains('(') {
            continue;
        }

        let blocks = context.blocks_for(idx0, diagnostics)?;
        let (xfield, yfield) = if let Some(expr) = clause.using.as_deref() {
            clause::parse_using(expr, &clause.raw)?
        } else {
            (
                UsingField {
                    column: 1,
                    negate: false,
                },
                UsingField {
                    column: 2,
                    negate: false,
                },
            )
        };

        let mut points: Vec<Value> = Vec::new();
        for row in data::rows_of(&blocks) {
            let re = pick(row, xfield.column, xfield.negate);
            let im = pick(row, yfield.column, yfield.negate);
            let (Some(re), Some(im)) = (re, im) else {
                continue;
            };
            if !re.is_finite() || !im.is_finite() {
                continue;
            }
            // Lua emits fixed decimals: Re and Im at 6 places.
            let pair = vec![fixed_value(re, 6), fixed_value(im, 6)];
            if xfield.column != 1
                && let Some(freq) = row.first().copied().flatten()
                && freq.is_finite()
            {
                points.push(json!({
                    "name": format!("{:.3} GHz", freq / 1e9),
                    "value": pair,
                }));
            } else {
                points.push(Value::Array(pair));
            }
        }

        if points.is_empty() {
            diagnostics.push(Diagnostic::new(
                "source.gnu-empty",
                Severity::Warning,
                "gnu",
                format!("clause {idx} selected no points"),
            ));
        }

        // Style: Smith ignores `set style line`; only inline tokens apply.
        let mut out_color = color(idx - 1).to_string();
        if let Some(lc) = clause.linecolor.as_deref()
            && let Some(resolved) = style::resolve_color(lc)
        {
            out_color = resolved;
        }

        let mut etype = "scatter";
        let mut symbol = "circle";
        let mut symbol_size = 5i32;
        let mut filled = true;

        let with_key = clause.with.as_deref().unwrap_or(script.data_style.as_str());
        if with_key == "lines" {
            etype = "line";
            symbol = "none";
            symbol_size = 0;
        }

        if let Some(pt) = clause.pointtype {
            if pt == 0 {
                etype = "line";
                symbol = "none";
                symbol_size = 0;
            } else if let Some(marker) = style::pointtype_marker(pt) {
                symbol = marker.symbol;
                symbol_size = marker.size;
                filled = marker.filled;
            }
        }

        let has_legend = clause.title.as_ref().is_some_and(|title| !title.is_empty());
        let sname = if has_legend {
            clause.title.clone().unwrap_or_default()
        } else {
            String::new()
        };
        if has_legend {
            legends.push(sname.clone());
        }

        data_series.push(json!({
            "name": sname,
            "type": etype,
            "symbol": symbol,
            "symbolSize": symbol_size,
            "smooth": false,
            "lineStyle": {"color": out_color, "width": 2},
            "itemStyle": style::item_style(&out_color, filled),
            "data": points,
        }));
    }

    option["legend"] = json!({
        "show": !legends.is_empty(),
        "data": legends,
        "top": 40,
        "left": "center",
        "orient": "horizontal",
        "textStyle": {"color": "#fff"},
    });
    if let Some(series) = option["series"].as_array_mut() {
        series.extend(data_series);
    }

    Ok(option)
}

fn pick(row: &[Option<f64>], column: usize, negate: bool) -> Option<f64> {
    row.get(column.checked_sub(1)?)?
        .map(|v| if negate { -v } else { v })
}

/// JSON number from a fixed-decimal rendering of `value` (Lua `%.<n>f`).
fn fixed_value(value: f64, decimals: usize) -> Value {
    let text = format!("{value:.decimals$}");
    match text.parse::<f64>().ok().and_then(Number::from_f64) {
        Some(number) => Value::Number(number),
        None => Value::Null,
    }
}

fn gnu_err(code: &'static str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, Severity::Error, "gnu", message)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::build;
    use crate::SmithBase;
    use crate::block::scan_echarts_divs;
    use crate::gnu::data::DataContext;
    use crate::gnu::script;
    use crate::load::SourceLimits;
    use crate::test_support::semantic_eq;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    fn build_inline(text: &str) -> (Value, Vec<echan_model::Diagnostic>) {
        let (script, mut diagnostics) = script::parse(text).expect("parse script");
        let limits = SourceLimits::default();
        let path = Path::new("/tmp/t.gnu");
        let ctx =
            DataContext::new(&script, path, text, &limits, &mut diagnostics).expect("context");
        let value = build(&script, &ctx, &mut diagnostics).expect("build smith");
        (value, diagnostics)
    }

    /// Series appended after the Smith template grid/labels series.
    fn data_series(value: &Value) -> &[Value] {
        let template_len = SmithBase::new().value()["series"]
            .as_array()
            .expect("template series")
            .len();
        let series = value["series"].as_array().expect("series");
        assert!(series.len() >= template_len);
        &series[template_len..]
    }

    #[test]
    fn gnu_smith_matches_golden() {
        let fixtures = fixtures_dir();
        let md = std::fs::read_to_string(fixtures.join("sources/blocks/gnu-smith.md")).expect("md");
        let scan = scan_echarts_divs(&md);
        let block = &scan.blocks[0];
        let external = block.attributes.get("external").expect("external");
        let script_path = fixtures.join("sources/blocks").join(external);
        let text = std::fs::read_to_string(&script_path).expect("script");
        let generated = crate::gnu::build(block, &script_path, &text, &SourceLimits::default())
            .expect("gnu build");
        assert!(
            generated
                .diagnostics
                .iter()
                .all(|d| d.severity != echan_model::Severity::Error),
            "{:?}",
            generated.diagnostics
        );
        let expected: Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures.join("p1/gnu-smith.json")).unwrap(),
        )
        .unwrap();
        let actual: Value = serde_json::from_str(&generated.option_json).unwrap();
        // Golden normalization (see fixtures/p1/gnu-smith.json provenance in
        // the task report): the Lua splitter breaks on commas inside
        // parentheses, emitting 32 empty artefact series for `cu(t,0.5)`
        // fragments; the paren-aware Rust parser skips those parametric
        // clauses silently, so the golden drops the empty artefacts.
        semantic_eq(&actual, &expected, "gnu-smith");
    }

    #[test]
    fn set_title_is_ignored_template_title_wins() {
        let (value, _) = build_inline(
            "lu(t) = 0\nset title \"ignored\"\nplot \"-\" using 1:2 with points\n1 0\ne\n",
        );
        assert_eq!(value["title"]["text"], "Smith Chart");
    }

    #[test]
    fn duplicate_legend_names_are_preserved() {
        let (value, _) = build_inline(
            "lu(t) = 0\n\
             plot \"-\" using 1:2 with points title \"A\", \"-\" using 1:2 with points title \"A\", \
             \"-\" using 1:2 with points title \"\"\n\
             1 0\ne\n1 0\ne\n1 0\ne\n",
        );
        assert_eq!(value["legend"]["data"], serde_json::json!(["A", "A"]));
        assert_eq!(value["legend"]["show"], true);
        assert_eq!(value["legend"]["top"], 40);
        let names: Vec<&str> = data_series(&value)
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["A", "A", ""]);
    }

    #[test]
    fn parametric_clause_is_skipped_silently() {
        let (value, diagnostics) = build_inline(
            "lu(t) = 0\nplot cua(t,0.5) with lines, \"-\" using 1:2 with points\n1 0\ne\n",
        );
        assert_eq!(data_series(&value).len(), 1);
        assert!(
            diagnostics
                .iter()
                .all(|d| d.code != "source.gnu-unsupported"),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn with_lines_switches_and_with_points_stays_scatter() {
        let (value, _) = build_inline(
            "lu(t) = 0\n\
             plot \"-\" using 1:2 with lines, \"-\" using 1:2 with points, \
             \"-\" using 1:2 with linespoints\n\
             1 0\ne\n1 0\ne\n1 0\ne\n",
        );
        let series = data_series(&value);
        let kinds: Vec<(&str, &str, i64)> = series
            .iter()
            .map(|s| {
                (
                    s["type"].as_str().unwrap(),
                    s["symbol"].as_str().unwrap(),
                    s["symbolSize"].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(kinds[0], ("line", "none", 0));
        assert_eq!(kinds[1], ("scatter", "circle", 5));
        // Unlike XY, only exactly `lines` switches in the Smith branch.
        assert_eq!(kinds[2], ("scatter", "circle", 5));
        assert!(series.iter().all(|s| s["coordinateSystem"].is_null()));
    }

    #[test]
    fn pointtype_markers_override_symbol_size_and_fill() {
        let (value, _) = build_inline(
            "lu(t) = 0\n\
             plot \"-\" using 1:2 with points pointtype 7, \
             \"-\" using 1:2 with points pointtype 11, \
             \"-\" using 1:2 with points pointtype 0\n\
             1 0\ne\n1 0\ne\n1 0\ne\n",
        );
        let series = data_series(&value);
        assert_eq!(series[0]["type"], "scatter");
        assert_eq!(series[0]["symbol"], "circle");
        assert_eq!(series[0]["symbolSize"], 7);
        assert_eq!(
            series[0]["itemStyle"],
            serde_json::json!({"color": series[0]["lineStyle"]["color"]})
        );

        assert_eq!(series[1]["type"], "scatter");
        assert_eq!(series[1]["symbol"], "path://M0,10 L10,-10 L-10,-10 Z");
        assert_eq!(series[1]["symbolSize"], 7);
        assert_eq!(series[1]["itemStyle"]["color"], "transparent");
        assert_eq!(
            series[1]["itemStyle"]["borderColor"],
            series[1]["lineStyle"]["color"]
        );

        assert_eq!(series[2]["type"], "line");
        assert_eq!(series[2]["symbol"], "none");
        assert_eq!(series[2]["symbolSize"], 0);
    }

    #[test]
    fn set_style_line_is_ignored_palette_at_clause_index() {
        let (value, _) = build_inline(
            "lu(t) = 0\n\
             set style line 1 lw 9 lc rgb \"#00ff00\" with points\n\
             plot cua(t) with lines, \"-\" using 1:2 linestyle 1 with points\n\
             1 0\ne\n",
        );
        let series = data_series(&value);
        assert_eq!(series.len(), 1);
        // Clause 2 (the parametric clause 1 is skipped but still counts).
        assert_eq!(series[0]["lineStyle"]["color"], "#5b9bd5");
        assert_eq!(series[0]["lineStyle"]["width"], 2);
        assert_eq!(series[0]["type"], "scatter");
    }

    #[test]
    fn named_frequency_points_when_using_x_is_not_column_1() {
        let (value, _) = build_inline(
            "lu(t) = 0\nplot \"-\" using 2:3 with points title \"T\"\n\
             200000000 1 0\n400000000 0 1\ne\n",
        );
        let data = &data_series(&value)[0]["data"];
        assert_eq!(data[0]["name"], "0.200 GHz");
        assert_eq!(data[1]["name"], "0.400 GHz");
        assert!((data[0]["value"][0].as_f64().unwrap() - 1.0).abs() < 1e-9);
        assert!((data[0]["value"][1].as_f64().unwrap() - 0.0).abs() < 1e-9);
        assert!((data[1]["value"][0].as_f64().unwrap() - 0.0).abs() < 1e-9);
        assert!((data[1]["value"][1].as_f64().unwrap() - 1.0).abs() < 1e-9);

        let (plain, _) = build_inline("lu(t) = 0\nplot \"-\" using 1:2 with points\n3 4\ne\n");
        let point = data_series(&plain)[0]["data"][0]
            .as_array()
            .expect("bare point");
        assert!((point[0].as_f64().unwrap() - 3.0).abs() < 1e-9);
        assert!((point[1].as_f64().unwrap() - 4.0).abs() < 1e-9);
    }

    #[test]
    fn using_negation_flips_selected_point() {
        let (value, _) = build_inline("lu(t) = 0\nplot \"-\" using (-$1):2 with points\n1 2\ne\n");
        let point = data_series(&value)[0]["data"][0].as_array().expect("point");
        assert!((point[0].as_f64().unwrap() - (-1.0)).abs() < 1e-9);
        assert!((point[1].as_f64().unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn empty_series_is_kept_with_a_warning() {
        let (value, diagnostics) =
            build_inline("lu(t) = 0\nplot \"-\" using 5:6 with points\n1 2\ne\n");
        let series = data_series(&value);
        assert_eq!(series.len(), 1);
        assert_eq!(series[0]["data"].as_array().unwrap().len(), 0);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "source.gnu-empty"
                    && d.severity == echan_model::Severity::Warning),
            "{diagnostics:?}"
        );
    }
}
