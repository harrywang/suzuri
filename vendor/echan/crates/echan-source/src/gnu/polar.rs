// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Polar gnuplot builder.
//!
//! Semantics mirror the Lua filter
//! (`../mars-doc/md2slides/lua/echarts.lua`: polar branch, `g.polar`).
//! Cartesian `(Re, Im)` points are converted to ECharts polar
//! `(radius, theta°)` points; `set style line` is ignored in this branch.

use std::collections::BTreeSet;

use echan_model::{Diagnostic, Severity};
use serde_json::{Number, Value, json};

use crate::gnu::clause::{self, UsingField};
use crate::gnu::data::{self, DataContext};
use crate::gnu::script::Script;
use crate::gnu::style;
use crate::palette::color;
use crate::touchstone::format_g;

pub(crate) fn build(
    script: &Script,
    context: &DataContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let plot = script
        .plot
        .as_ref()
        .ok_or_else(|| gnu_err("source.gnu-parse", "no plot command in the script"))?;

    let mut series: Vec<Value> = Vec::new();
    let mut legends: Vec<String> = Vec::new();
    let mut seen_legends: BTreeSet<(String, String)> = BTreeSet::new();
    // Max of the emitted (rounded) radius values over all clauses.
    let mut r_max = 0.0_f64;

    for (idx0, clause) in plot.clauses.iter().enumerate() {
        let idx = idx0 + 1;
        // Parametric helpers (e.g. `cua(t)`) are skipped silently.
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
            let r = re.hypot(im);
            let theta = im.atan2(re).to_degrees();
            if !r.is_finite() || !theta.is_finite() {
                continue;
            }
            // Lua emits fixed decimals: r at 4, theta at 6.
            let r_rounded = fixed_value(r, 4);
            if let Some(value) = r_rounded.as_f64()
                && value > r_max
            {
                r_max = value;
            }
            let pair = vec![r_rounded, fixed_value(theta, 6)];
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

        // Style: polar ignores `set style line`; only inline tokens apply.
        let mut out_color = color(idx - 1).to_string();
        if let Some(lc) = clause.linecolor.as_deref()
            && let Some(resolved) = style::resolve_color(lc)
        {
            out_color = resolved;
        }

        let mut etype = "line";
        let mut symbol = "none";
        let mut symbol_size = 0i32;
        let mut filled = true;

        let with_key = clause.with.as_deref().unwrap_or(script.data_style.as_str());
        if with_key == "points" || with_key == "linespoints" {
            etype = "scatter";
            symbol = "circle";
            symbol_size = 5;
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
        if has_legend && seen_legends.insert((out_color.clone(), sname.clone())) {
            legends.push(sname.clone());
        }

        series.push(json!({
            "name": sname,
            "type": etype,
            "coordinateSystem": "polar",
            "symbol": symbol,
            "symbolSize": symbol_size,
            "smooth": false,
            "lineStyle": {"color": out_color, "width": 2},
            "itemStyle": style::item_style(&out_color, filled),
            "data": points,
        }));
    }

    let radius_max = if r_max > 0.0 {
        number_g((r_max * 10.0).ceil() / 10.0, 4)
    } else {
        json!(1)
    };

    Ok(json!({
        "backgroundColor": "transparent",
        "title": {
            "text": script.title,
            "top": 4,
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "legend": {
            "show": !legends.is_empty(),
            "data": legends,
            "top": 30,
            "left": "center",
            "orient": "horizontal",
            "textStyle": {"color": "#fff"},
        },
        "polar": {"center": ["50%", "55%"], "radius": "75%"},
        "angleAxis": {
            "type": "value",
            "startAngle": 180,
            "clockwise": false,
            "min": -180,
            "max": 180,
            "interval": 30,
            "axisLabel": {"color": "#fff", "formatter": "{value}°"},
            "splitLine": {"lineStyle": {"color": "#444"}},
            "axisLine": {"lineStyle": {"color": "#666"}},
        },
        "radiusAxis": {
            "type": "value",
            "name": script.ylabel,
            "nameLocation": "end",
            "min": 0,
            "max": radius_max,
            "axisLabel": {"color": "#fff"},
            "splitLine": {"lineStyle": {"color": "#333"}},
            "nameTextStyle": {"color": "#fff", "fontSize": 13},
        },
        "tooltip": {
            "trigger": "item",
            "axisPointer": {"type": "cross", "lineStyle": {"color": "#8888cc"}},
            "backgroundColor": "#16213e",
            "borderColor": "#5555aa",
            "textStyle": {"color": "#c8c8e8"},
        },
        "series": series,
    }))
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

/// JSON number from the `%.<precision>g` rendering of `value`.
fn number_g(value: f64, precision: usize) -> Value {
    let text = format_g(value, precision);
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
        let value = build(&script, &ctx, &mut diagnostics).expect("build polar");
        (value, diagnostics)
    }

    #[test]
    fn gnu_polar_matches_golden() {
        let fixtures = fixtures_dir();
        let md = std::fs::read_to_string(fixtures.join("sources/blocks/gnu-polar.md")).expect("md");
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
            &std::fs::read_to_string(fixtures.join("p1/gnu-polar.json")).unwrap(),
        )
        .unwrap();
        let actual: Value = serde_json::from_str(&generated.option_json).unwrap();
        semantic_eq(&actual, &expected, "gnu-polar");
    }

    #[test]
    fn legend_dedupes_by_color_and_title() {
        let (value, _) = build_inline(
            "set grid polar\n\
             plot \"-\" using 1:2 linecolor rgb \"#ff0000\" title \"A\" with lines, \
             \"-\" using 1:2 linecolor rgb \"#ff0000\" title \"A\" with lines, \
             \"-\" using 1:2 linecolor rgb \"#00ff00\" title \"A\" with lines\n\
             1 0\ne\n1 0\ne\n1 0\ne\n",
        );
        let series = value["series"].as_array().unwrap();
        assert_eq!(series.len(), 3);
        assert!(series.iter().all(|s| s["name"] == "A"));
        // Same (colour, title) collapses; a different colour keeps its entry.
        assert_eq!(value["legend"]["data"], serde_json::json!(["A", "A"]));
        assert_eq!(value["legend"]["show"], true);
    }

    #[test]
    fn named_frequency_points_when_using_x_is_not_column_1() {
        let (value, _) = build_inline(
            "set grid polar\n\
             plot \"-\" using 2:3 with points title \"T\"\n\
             200000000 1 0\n400000000 0 1\ne\n",
        );
        let data = &value["series"][0]["data"];
        assert_eq!(data[0]["name"], "0.200 GHz");
        assert_eq!(data[1]["name"], "0.400 GHz");
        let first = data[0]["value"].as_array().unwrap();
        assert!((first[0].as_f64().unwrap() - 1.0).abs() < 1e-9);
        assert!((first[1].as_f64().unwrap() - 0.0).abs() < 1e-9);
        let second = data[1]["value"].as_array().unwrap();
        assert!((second[0].as_f64().unwrap() - 1.0).abs() < 1e-9);
        assert!((second[1].as_f64().unwrap() - 90.0).abs() < 1e-6);

        // using_x == 1 emits bare [r, theta] points.
        let (plain, _) = build_inline("set grid polar\nplot \"-\" using 1:2 with lines\n3 4\ne\n");
        let point = plain["series"][0]["data"][0]
            .as_array()
            .expect("bare point");
        assert!((point[0].as_f64().unwrap() - 5.0).abs() < 1e-9);
        assert!((point[1].as_f64().unwrap() - 53.130102).abs() < 1e-6);
    }

    #[test]
    fn using_negation_flips_theta() {
        let (value, _) =
            build_inline("set grid polar\nplot \"-\" using (-$1):2 with lines\n1 0\n0 1\ne\n");
        let data = &value["series"][0]["data"];
        assert!((data[0][1].as_f64().unwrap() - 180.0).abs() < 1e-9);
        assert!((data[1][1].as_f64().unwrap() - 90.0).abs() < 1e-9);
    }

    #[test]
    fn parametric_clause_is_skipped_silently() {
        let (value, diagnostics) = build_inline(
            "set grid polar\nplot cua(t) with lines, \"-\" using 1:2 with lines\n3 4\ne\n",
        );
        assert_eq!(value["series"].as_array().unwrap().len(), 1);
        assert!(
            diagnostics
                .iter()
                .all(|d| d.code != "source.gnu-unsupported"),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn set_style_line_is_ignored_in_polar() {
        let (value, _) = build_inline(
            "set grid polar\n\
             set style line 1 lw 9 lc rgb \"#00ff00\" with points\n\
             plot \"-\" using 1:2 linestyle 1 with lines\n1 0\ne\n",
        );
        let series = &value["series"][0];
        // Palette colour of clause 1 and the fixed polar width 2.
        assert_eq!(series["lineStyle"]["color"], "#e8c547");
        assert_eq!(series["lineStyle"]["width"], 2);
        assert_eq!(series["type"], "line");
    }

    #[test]
    fn with_points_and_linespoints_switch_others_do_not() {
        let (value, _) = build_inline(
            "set grid polar\n\
             plot \"-\" using 1:2 with points, \"-\" using 1:2 with linespoints, \
             \"-\" using 1:2 with lines, \"-\" using 1:2 with dots\n\
             1 0\ne\n1 0\ne\n1 0\ne\n1 0\ne\n",
        );
        let series = value["series"].as_array().unwrap();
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
        assert_eq!(kinds[0], ("scatter", "circle", 5));
        assert_eq!(kinds[1], ("scatter", "circle", 5));
        assert_eq!(kinds[2], ("line", "none", 0));
        assert_eq!(kinds[3], ("line", "none", 0));

        // `set style data` supplies the default when the clause has no `with`.
        let (styled, _) =
            build_inline("set grid polar\nset style data points\nplot \"-\" using 1:2\n1 0\ne\n");
        assert_eq!(styled["series"][0]["type"], "scatter");
        assert_eq!(styled["series"][0]["symbol"], "circle");
        assert_eq!(styled["series"][0]["symbolSize"], 5);
    }

    #[test]
    fn pointtype_zero_forces_line_and_marker_overrides() {
        let (value, _) = build_inline(
            "set grid polar\n\
             plot \"-\" using 1:2 with points pointtype 0, \"-\" using 1:2 with points pointtype 6\n\
             1 0\ne\n1 0\ne\n",
        );
        let series = value["series"].as_array().unwrap();
        assert_eq!(series[0]["type"], "line");
        assert_eq!(series[0]["symbol"], "none");
        assert_eq!(series[0]["symbolSize"], 0);
        assert_eq!(
            series[0]["itemStyle"],
            serde_json::json!({"color": "#e8c547"})
        );

        assert_eq!(series[1]["type"], "scatter");
        assert_eq!(series[1]["symbol"], "circle");
        assert_eq!(series[1]["symbolSize"], 7);
        assert_eq!(
            series[1]["itemStyle"]["borderColor"],
            series[1]["lineStyle"]["color"]
        );
        assert_eq!(series[1]["itemStyle"]["color"], "transparent");
    }

    #[test]
    fn radius_axis_max_is_ceil_tenth_or_one() {
        let (value, _) =
            build_inline("set grid polar\nplot \"-\" using 1:2 with lines\n1.01 0\n0 0.5\ne\n");
        let max = value["radiusAxis"]["max"].as_f64().unwrap();
        assert!((max - 1.1).abs() < 1e-9, "max {max}");

        // Zero-radius points only: r_max stays 0, so the axis max is 1.
        let (zero, _) = build_inline("set grid polar\nplot \"-\" using 1:2 with lines\n0 0\ne\n");
        assert_eq!(zero["radiusAxis"]["max"], 1);
    }

    #[test]
    fn empty_series_is_kept_with_a_warning() {
        let (value, diagnostics) =
            build_inline("set grid polar\nplot \"-\" using 5:6 with lines\n1 2\ne\n");
        let series = &value["series"][0];
        assert_eq!(series["data"].as_array().unwrap().len(), 0);
        assert_eq!(value["radiusAxis"]["max"], 1);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "source.gnu-empty"
                    && d.severity == echan_model::Severity::Warning),
            "{diagnostics:?}"
        );
    }
}
