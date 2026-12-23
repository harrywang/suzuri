// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! XY gnuplot builder.
//!
//! Semantics mirror the Lua filter
//! (`../mars-doc/md2slides/lua/echarts.lua`: gnu_build_xy 2550-2760) and the
//! plan Task 5 contract. Data is pre-scaled by engineering notation; no JS
//! formatter is emitted.

use echan_model::{Diagnostic, Severity};
use serde_json::{Value, json};

use crate::gnu::clause::{self, PlotClause};
use crate::gnu::data::{self, DataContext};
use crate::gnu::script::Script;
use crate::gnu::style;
use crate::palette::color;
use crate::scale::{Eng, eng_scale};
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
    // Engineering references and raw extents over all emitted raw points.
    let mut vref_x = 0.0_f64;
    let mut vref_y = 0.0_f64;
    let mut raw_x = (f64::INFINITY, f64::NEG_INFINITY);
    let mut raw_y = (f64::INFINITY, f64::NEG_INFINITY);
    // Raw per-clause points kept so we can scale after refs are known.
    let mut clause_points: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut clause_meta: Vec<ClauseMeta> = Vec::new();

    for (idx0, clause) in plot.clauses.iter().enumerate() {
        let idx = idx0 + 1;
        if clause.source.contains('(') {
            diagnostics.push(Diagnostic::new(
                "source.gnu-unsupported",
                Severity::Warning,
                "gnu",
                format!("clause {idx}: function source skipped"),
            ));
            continue;
        }

        let blocks = context.blocks_for(idx0, diagnostics)?;
        let (xfield, yfield) = if let Some(expr) = clause.using.as_deref() {
            clause::parse_using(expr, &clause.raw)?
        } else {
            (
                clause::UsingField {
                    column: 1,
                    negate: false,
                },
                clause::UsingField {
                    column: 2,
                    negate: false,
                },
            )
        };

        let mut points: Vec<(f64, f64)> = Vec::new();
        for row in data::rows_of(&blocks) {
            let x = pick(row, xfield.column, xfield.negate);
            let y = pick(row, yfield.column, yfield.negate);
            let (Some(x), Some(y)) = (x, y) else { continue };
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            if x.abs() > vref_x {
                vref_x = x.abs();
            }
            if y.abs() > vref_y {
                vref_y = y.abs();
            }
            raw_x = (raw_x.0.min(x), raw_x.1.max(x));
            raw_y = (raw_y.0.min(y), raw_y.1.max(y));
            points.push((x, y));
        }

        clause_points.push(points);
        clause_meta.push(ClauseMeta { idx, clause });
    }

    let eng_x = if script.logscale_x {
        None
    } else {
        eng_scale(vref_x)
    };
    let eng_y = if script.logscale_y {
        None
    } else {
        eng_scale(vref_y)
    };
    let factor_x = eng_x.as_ref().map(|e| e.factor).unwrap_or(1.0);
    let factor_y = eng_y.as_ref().map(|e| e.factor).unwrap_or(1.0);

    for (meta, points) in clause_meta.iter().zip(clause_points) {
        let idx = meta.idx;
        let clause = meta.clause;

        if points.is_empty() {
            diagnostics.push(Diagnostic::new(
                "source.gnu-empty",
                Severity::Warning,
                "gnu",
                format!("clause {idx} selected no points"),
            ));
        }

        let style = resolve_style(script, clause, idx);
        let data: Vec<Value> = points
            .into_iter()
            .map(|(x, y)| json!([number_g(x / factor_x, 6), number_g(y / factor_y, 6)]))
            .collect();

        if let Some(title) = clause.title.as_ref() {
            legends.push(title.clone());
        }

        series.push(json!({
            "name": clause.title.clone().unwrap_or_default(),
            "type": style.etype,
            "symbol": style.symbol,
            "symbolSize": style.symbol_size,
            "smooth": false,
            "lineStyle": {"color": style.color, "width": style.lwidth},
            "itemStyle": style::item_style(&style.color, style.filled),
            "data": data,
        }));
    }

    let x_name = axis_name(&script.xlabel, eng_x.as_ref());
    let y_name = axis_name(&script.ylabel, eng_y.as_ref());
    let grid_color = if script.grid { "#444" } else { "#2a2a2a" };

    let mut x_axis = json!({
        "type": if script.logscale_x { "log" } else { "value" },
        "name": x_name,
        "nameLocation": "middle",
        "nameGap": 35,
        "axisLabel": {"color": "#fff", "hideOverlap": true},
        "splitLine": {"lineStyle": {"color": grid_color}},
        "nameTextStyle": {"color": "#fff", "fontSize": 14},
    });
    let mut y_axis = json!({
        "type": if script.logscale_y { "log" } else { "value" },
        "name": y_name,
        "nameLocation": "middle",
        "nameGap": 55,
        "axisLabel": {"color": "#fff"},
        "splitLine": {"lineStyle": {"color": grid_color}},
        "nameTextStyle": {"color": "#fff", "fontSize": 14},
    });
    if let Some(spec) = script.xrange.as_ref() {
        apply_range(&mut x_axis, spec, raw_x, eng_x.as_ref(), "x", diagnostics);
    } else if let Some(eng) = eng_x.as_ref()
        && raw_x.0.is_finite()
    {
        apply_scaled_nice_extent(&mut x_axis, raw_x, eng.factor);
    }
    if let Some(spec) = script.yrange.as_ref() {
        apply_range(&mut y_axis, spec, raw_y, eng_y.as_ref(), "y", diagnostics);
    } else if let Some(eng) = eng_y.as_ref()
        && raw_y.0.is_finite()
    {
        apply_scaled_nice_extent(&mut y_axis, raw_y, eng.factor);
    }

    // Tooltip shape matches the Lua XY builder (echarts.lua gnu_build_xy).
    Ok(json!({
        "backgroundColor": "transparent",
        "title": {
            "text": script.title,
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "legend": {
            "show": script.key && !legends.is_empty(),
            "data": legends,
            "top": 40,
            "left": "center",
            "orient": "horizontal",
            "textStyle": {"color": "#fff"},
        },
        "grid": {"top": "17%", "bottom": "12%", "left": "12%", "right": "5%"},
        "tooltip": {
            "trigger": "axis",
            "axisPointer": {"type": "cross", "lineStyle": {"color": "#8888cc"}},
            "backgroundColor": "#16213e",
            "borderColor": "#5555aa",
            "textStyle": {"color": "#c8c8e8"},
        },
        "xAxis": x_axis,
        "yAxis": y_axis,
        "series": series,
    }))
}

struct ClauseMeta<'a> {
    idx: usize,
    clause: &'a PlotClause,
}

struct ResolvedStyle {
    etype: &'static str,
    symbol: &'static str,
    symbol_size: i32,
    color: String,
    lwidth: f64,
    filled: bool,
}

fn resolve_style(script: &Script, clause: &PlotClause, idx: usize) -> ResolvedStyle {
    let mut etype = "line";
    let mut symbol = "none";
    let mut symbol_size = 0i32;
    let mut out_color = color(idx - 1).to_string();
    let mut lwidth = 2.0f64;
    let mut filled = true;

    if let Some(ls) = clause.linestyle.and_then(|n| script.styles.get(&n)) {
        if let Some(lc) = ls.color.as_deref() {
            out_color = style::resolve_color(lc).unwrap_or_else(|| lc.to_string());
        }
        if let Some(w) = ls.width {
            lwidth = w;
        }
        if let Some(with) = ls.with.as_deref()
            && let Some(gs) = style::lookup_style(with)
        {
            etype = gs.etype;
            symbol = gs.symbol;
            symbol_size = gs.symbol_size;
        }
    }

    let with_key = clause.with.as_deref().unwrap_or(script.data_style.as_str());
    if let Some(gs) = style::lookup_style(with_key) {
        etype = gs.etype;
        symbol = gs.symbol;
        symbol_size = gs.symbol_size;
    }

    if let Some(lc) = clause.linecolor.as_deref()
        && let Some(resolved) = style::resolve_color(lc)
    {
        out_color = resolved;
        // Unknown inline colour: keep the palette/style colour (Lua fallback).
    }

    if let Some(pt) = clause.pointtype {
        if pt == 0 {
            symbol = "none";
            symbol_size = 0;
            filled = true;
        } else if let Some(marker) = style::pointtype_marker(pt) {
            symbol = marker.symbol;
            symbol_size = marker.size;
            filled = marker.filled;
        }
    }

    ResolvedStyle {
        etype,
        symbol,
        symbol_size,
        color: out_color,
        lwidth,
        filled,
    }
}

fn pick(row: &[Option<f64>], column: usize, negate: bool) -> Option<f64> {
    row.get(column.checked_sub(1)?)?
        .map(|v| if negate { -v } else { v })
}

fn number_g(value: f64, precision: usize) -> Value {
    let rounded = format_g(value, precision).parse::<f64>().unwrap_or(value);
    serde_json::Number::from_f64(rounded).map_or(Value::Null, Value::Number)
}

fn axis_name(name: &str, eng: Option<&Eng>) -> String {
    match eng {
        Some(e) => format!("{name} [{}]", e.label),
        None => name.to_string(),
    }
}

/// Pins the scaled axis to the nice extent ECharts computes on the raw data.
///
/// The Lua filter applies engineering notation by dividing data values and
/// leaving ECharts to scale the resulting numbers (`gnu_build_xy`); the deck's
/// reference instead renders raw values with a JS formatter. Scaling before
/// `niceScaleExtent` can change `ceil(max / interval)` by one ulp (for example
/// `1e-5 / 2e-6`), so the extent and interval are derived in the raw domain
/// with ECharts' `Interval.ts#calcNiceExtent` / `util/number.ts#nice` rules and
/// then divided by the engineering factor.
fn apply_scaled_nice_extent(axis: &mut Value, raw: (f64, f64), factor: f64) {
    let Some((min, max, interval)) = scaled_nice_extent(raw, None, None, factor) else {
        return;
    };
    axis["min"] = number_g(min, 8);
    axis["max"] = number_g(max, 8);
    axis["interval"] = number_g(interval, 8);
}

/// Computes ECharts' niced interval scale extent in the raw (pre-engineering)
/// domain with optional fixed bounds (`Interval.ts#calcNiceExtent`), returning
/// `(min, max, interval)` divided by `factor`.
fn scaled_nice_extent(
    raw: (f64, f64),
    user_min: Option<f64>,
    user_max: Option<f64>,
    factor: f64,
) -> Option<(f64, f64, f64)> {
    let (data_min, data_max) = raw;
    let mut min = user_min.unwrap_or(data_min);
    let mut max = user_max.unwrap_or(data_max);
    // `ScaleRawExtentInfo.calculate`: `needCrossZero` only pins an open side.
    if user_min.is_none() && min > 0.0 && max > 0.0 {
        min = 0.0;
    }
    if user_max.is_none() && min < 0.0 && max < 0.0 {
        max = 0.0;
    }
    if min == max {
        if min == 0.0 {
            max = 1.0;
        } else {
            let expand = min.abs() / 2.0;
            if user_max.is_none() {
                max += expand;
                min -= expand;
            } else {
                min -= expand;
            }
        }
    }
    if max < min {
        std::mem::swap(&mut min, &mut max);
    }
    let auto_interval = nice((max - min) / 5.0, true);
    if auto_interval == 0.0 || !auto_interval.is_finite() {
        return None;
    }
    let precision = get_precision(auto_interval) + 2;
    let expanded_min = if user_min.is_some() {
        min
    } else {
        round((min / auto_interval).floor() * auto_interval, precision)
    };
    let expanded_max = if user_max.is_some() {
        max
    } else {
        round((max / auto_interval).ceil() * auto_interval, precision)
    };
    Some((
        expanded_min / factor,
        expanded_max / factor,
        auto_interval / factor,
    ))
}

/// ECharts `nice(val, round = true)` (`src/util/number.ts`).
fn nice(value: f64, round_flag: bool) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return 0.0;
    }
    let magnitude = value.abs();
    let mut exponent = magnitude.log10().floor() as i32;
    // `quantityExponent` repairs a log10 rounding error at exact powers.
    if magnitude / 10f64.powi(exponent) >= 10.0 {
        exponent += 1;
    }
    let exp10 = 10f64.powi(exponent);
    let fraction = value / exp10;
    let nice_fraction = if round_flag {
        if fraction < 1.5 {
            1.0
        } else if fraction < 2.5 {
            2.0
        } else if fraction < 4.0 {
            3.0
        } else if fraction < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if fraction < 1.0 {
        1.0
    } else if fraction < 2.0 {
        2.0
    } else if fraction < 3.0 {
        3.0
    } else if fraction < 5.0 {
        5.0
    } else {
        10.0
    };
    let value = nice_fraction * exp10;
    // `nice` fixes IEEE 754 residue with `toFixed` (`src/util/number.ts`).
    if exponent >= -20 {
        round(value, (-exponent).max(0) as usize)
    } else {
        value
    }
}

/// ECharts `getPrecision` (`src/util/number.ts`): decimal grid count, falling
/// back to `getPrecisionSafe` for values at or below `1e-14`.
fn get_precision(value: f64) -> usize {
    if value == 0.0 || !value.is_finite() {
        return 0;
    }
    let value = value.abs();
    if value > 1e-14 {
        let mut scale = 1.0;
        for precision in 0..15 {
            if (value * scale).round() / scale == value {
                return precision;
            }
            scale *= 10.0;
        }
    }
    // `getPrecisionSafe` parses the shortest decimal string; for scientific
    // notation `1e-15` that is `-exponent` digits.
    let text = format!("{value:e}");
    let Some((significand, exponent)) = text.split_once('e') else {
        return 0;
    };
    let exponent = exponent.parse::<i32>().unwrap_or(0);
    let fraction_digits = significand
        .split_once('.')
        .map(|(_, fraction)| fraction.len())
        .unwrap_or(0);
    (fraction_digits as i32 - exponent).max(0) as usize
}

/// ECharts `round` (`src/util/number.ts`) uses `Number.prototype.toFixed`;
/// precision is capped at 20 by the ECharts implementation.
fn round(value: f64, precision: usize) -> f64 {
    let precision = precision.min(20);
    let text = format!("{value:.precision$}");
    let rounded = text.parse::<f64>().unwrap_or(value);
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn apply_range(
    axis: &mut Value,
    spec: &crate::gnu::script::RangeSpec,
    raw: (f64, f64),
    eng: Option<&Eng>,
    axis_label: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let factor = eng.map(|e| e.factor).unwrap_or(1.0);
    let min = spec
        .min
        .as_deref()
        .and_then(|bound| parse_bound(bound, axis_label, "min", diagnostics));
    let max = spec
        .max
        .as_deref()
        .and_then(|bound| parse_bound(bound, axis_label, "max", diagnostics));
    if let (Some(min), Some(max)) = (min, max) {
        axis["min"] = number_g(min / factor, 8);
        axis["max"] = number_g(max / factor, 8);
        return;
    }
    if min.is_none() && max.is_none() {
        return;
    }
    // One-sided range on an engineering-scaled axis: ECharts would nice the
    // open side from the already-divided data, which can differ by one ulp
    // from the raw-domain nice extent. Keep the explicit side fixed and derive
    // the open extent and interval in the raw domain, then scale once.
    if factor != 1.0
        && raw.0.is_finite()
        && raw.1.is_finite()
        && let Some((nice_min, nice_max, interval)) = scaled_nice_extent(raw, min, max, factor)
    {
        axis["min"] = number_g(nice_min, 8);
        axis["max"] = number_g(nice_max, 8);
        axis["interval"] = number_g(interval, 8);
        return;
    }
    if let Some(min) = min {
        axis["min"] = number_g(min / factor, 8);
    }
    if let Some(max) = max {
        axis["max"] = number_g(max / factor, 8);
    }
}

fn parse_bound(
    raw: &str,
    axis_label: &str,
    which: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed == "*" {
        return None;
    }
    if trimmed.ends_with('*') {
        // open bound with numeric prefix is not used by the corpus; treat as open.
        return None;
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() => Some(value),
        _ => {
            diagnostics.push(Diagnostic::new(
                "source.gnu-range",
                Severity::Info,
                "gnu",
                format!("{axis_label} axis {which} range bound `{raw}` is not numeric; ignored"),
            ));
            None
        }
    }
}

fn gnu_err(code: &'static str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, Severity::Error, "gnu", message)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::Value;

    use super::{apply_scaled_nice_extent, build};
    use crate::block::scan_echarts_divs;
    use crate::gnu::data::DataContext;
    use crate::gnu::script;
    use crate::load::SourceLimits;
    use crate::test_support::semantic_eq;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    fn build_fixture(name: &str) -> (String, Vec<echan_model::Diagnostic>) {
        let fixtures = fixtures_dir();
        let md = std::fs::read_to_string(fixtures.join(format!("sources/blocks/{name}.md")))
            .expect("md");
        let scan = scan_echarts_divs(&md);
        let block = &scan.blocks[0];
        let external = block.attributes.get("external").expect("external");
        let script_path = fixtures.join("sources/blocks").join(external);
        let text = std::fs::read_to_string(&script_path).expect("script");
        let (script, mut diagnostics) = script::parse(&text).expect("parse");
        let limits = SourceLimits::default();
        let context = DataContext::new(&script, &script_path, &text, &limits, &mut diagnostics)
            .expect("context");
        let value = build(&script, &context, &mut diagnostics).expect("build");
        (serde_json::to_string(&value).unwrap(), diagnostics)
    }

    #[test]
    fn gnu_xy_matches_golden() {
        let (actual, diagnostics) = build_fixture("gnu-xy");
        assert!(
            diagnostics
                .iter()
                .all(|d| d.severity != echan_model::Severity::Error),
            "{diagnostics:?}"
        );
        let expected: Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures_dir().join("p1/gnu-xy.json")).unwrap(),
        )
        .unwrap();
        let actual: Value = serde_json::from_str(&actual).unwrap();
        semantic_eq(&actual, &expected, "gnu-xy");
    }

    #[test]
    fn gnu_xy_scale_applies_engineering_notation() {
        let (actual, diagnostics) = build_fixture("gnu-xy-scale");
        assert!(
            diagnostics
                .iter()
                .all(|d| d.severity != echan_model::Severity::Error),
            "{diagnostics:?}"
        );
        let actual: Value = serde_json::from_str(&actual).unwrap();
        let x_name = actual["xAxis"]["name"].as_str().unwrap();
        let y_name = actual["yAxis"]["name"].as_str().unwrap();
        // Exact names as produced from the Lua/golden-captured scale script:
        // x uses L values around 1e-6 (eng ×10⁻⁶), y uses Cbc values around 1e-15 (eng ×10⁻¹⁵).
        assert_eq!(x_name, "L [×10⁻⁶]");
        assert_eq!(y_name, "Cbc Meas. Cbc Sim. [×10⁻¹⁵]");
        // No JS formatter field emitted.
        assert!(
            actual["xAxis"].get("axisLabel").is_none()
                || actual["xAxis"]["axisLabel"].get("formatter").is_none()
        );
        assert!(
            actual["yAxis"].get("axisLabel").is_none()
                || actual["yAxis"]["axisLabel"].get("formatter").is_none()
        );

        // Spot-check first emitted point against raw-column scaling.
        // Raw first data row in Cbc_vs_LE0_plot.gnu: x(col1)=1.00000e-06, y(col3)=2.15798e-15.
        let first_x = actual["series"][0]["data"][0][0].as_f64().unwrap();
        let first_y = actual["series"][0]["data"][0][1].as_f64().unwrap();
        assert!(
            (first_x - 1.0).abs() < 1e-6,
            "scaled x first point {first_x}"
        );
        assert!(
            (first_y - 2.15798).abs() < 1e-4,
            "scaled y first point {first_y}"
        );
        // Raw-domain nice extents preserved across the engineering divide.
        assert_eq!(actual["xAxis"]["min"].as_f64(), Some(0.0));
        assert_eq!(actual["xAxis"]["max"].as_f64(), Some(12.0));
        assert_eq!(actual["xAxis"]["interval"].as_f64(), Some(2.0));
        assert_eq!(actual["yAxis"]["min"].as_f64(), Some(0.0));
        assert_eq!(actual["yAxis"]["max"].as_f64(), Some(21.0));
        assert_eq!(actual["yAxis"]["interval"].as_f64(), Some(3.0));
    }

    #[test]
    fn scaled_nice_extent_keeps_raw_float_ceil_and_tiny_precision() {
        // `1e-5 / 2e-6` is `5.000000000000001` in IEEE 754, so the raw-domain
        // nice extent reaches 12 (not 10). Tiny intervals must survive
        // `getPrecisionSafe` rounding: the y extent is 0..21 step 3.
        let mut x = serde_json::json!({});
        apply_scaled_nice_extent(&mut x, (1e-6, 1e-5), 1e-6);
        assert_eq!(x["min"].as_f64(), Some(0.0));
        assert_eq!(x["max"].as_f64(), Some(12.0));
        assert_eq!(x["interval"].as_f64(), Some(2.0));

        let mut y = serde_json::json!({});
        apply_scaled_nice_extent(&mut y, (1.15e-15, 1.98004e-14), 1e-15);
        assert_eq!(y["min"].as_f64(), Some(0.0));
        assert_eq!(y["max"].as_f64(), Some(21.0));
        assert_eq!(y["interval"].as_f64(), Some(3.0));
    }

    #[test]
    fn gnu_xy_engineering_one_sided_range_nices_open_bound_in_raw_domain() {
        // The open max side must ceil `1e-5 / 2e-6` in the raw domain
        // (6 × 2e-6 = 1.2e-5 → 12), not after dividing data to [1, 10]
        // (where 10 / 2 is exactly 5 → max 10). The explicit min stays fixed.
        let script_text =
            "set yrange [1e-6:*]\nplot \"-\" using 1:2 with points\n1 1e-6\n2 1e-5\ne\n";
        let (script, mut diagnostics) = script::parse(script_text).unwrap();
        let limits = SourceLimits::default();
        let path = std::path::Path::new("/tmp/t.gnu");
        let ctx = DataContext::new(&script, path, script_text, &limits, &mut diagnostics).unwrap();
        let v = build(&script, &ctx, &mut diagnostics).unwrap();
        assert_eq!(v["yAxis"]["name"].as_str().unwrap(), " [×10⁻⁶]");
        assert_eq!(v["yAxis"]["min"].as_f64(), Some(1.0));
        assert_eq!(v["yAxis"]["max"].as_f64(), Some(12.0));
        assert_eq!(v["yAxis"]["interval"].as_f64(), Some(2.0));
    }

    #[test]
    fn gnu_xy_logscale_not_scaled() {
        let script_text = "set logscale x\nset xlabel \"x\"\nset ylabel \"y\"\nplot \"-\" using 1:2 with lines\n10000 5\n20000 6\ne\n";
        let (script, mut diagnostics) = script::parse(script_text).unwrap();
        let limits = SourceLimits::default();
        let path = std::path::Path::new("/tmp/t.gnu");
        let ctx = DataContext::new(&script, path, script_text, &limits, &mut diagnostics).unwrap();
        let v = build(&script, &ctx, &mut diagnostics).unwrap();
        let x_name = v["xAxis"]["name"].as_str().unwrap();
        assert_eq!(x_name, "x");
        // values not divided
        let x0 = v["series"][0]["data"][0][0].as_f64().unwrap();
        assert!((x0 - 10000.0).abs() < 1e-6);
    }

    #[test]
    fn gnu_xy_scales_x_only_and_divides_xrange_bounds() {
        // x values are in the 10^4 range (scaled to ×10³); y values stay in [1e-3, 1e4) (unscaled).
        let script_text = "set xlabel \"freq\"\nset ylabel \"gain\"\nset xrange [10000:20000]\nplot \"-\" using 1:2 with lines\n10000 5\n20000 6\ne\n";
        let (script, mut diagnostics) = script::parse(script_text).unwrap();
        let limits = SourceLimits::default();
        let path = std::path::Path::new("/tmp/t.gnu");
        let ctx = DataContext::new(&script, path, script_text, &limits, &mut diagnostics).unwrap();
        let v = build(&script, &ctx, &mut diagnostics).unwrap();

        assert_eq!(v["xAxis"]["name"].as_str().unwrap(), "freq [×10³]");
        assert_eq!(v["yAxis"]["name"].as_str().unwrap(), "gain");

        let x0 = v["series"][0]["data"][0][0].as_f64().unwrap();
        let y0 = v["series"][0]["data"][0][1].as_f64().unwrap();
        let x1 = v["series"][0]["data"][1][0].as_f64().unwrap();
        let y1 = v["series"][0]["data"][1][1].as_f64().unwrap();
        assert!((x0 - 10.0).abs() < 1e-6, "x scaled: {x0}");
        assert!((x1 - 20.0).abs() < 1e-6, "x scaled: {x1}");
        assert!((y0 - 5.0).abs() < 1e-6, "y unscaled: {y0}");
        assert!((y1 - 6.0).abs() < 1e-6, "y unscaled: {y1}");

        // xrange bounds are divided by the same x eng factor (1e3).
        let xmin = v["xAxis"]["min"].as_f64().unwrap();
        let xmax = v["xAxis"]["max"].as_f64().unwrap();
        assert!((xmin - 10.0).abs() < 1e-6, "xmin scaled: {xmin}");
        assert!((xmax - 20.0).abs() < 1e-6, "xmax scaled: {xmax}");
    }

    #[test]
    fn gnu_xy_using_negation_and_invalid_expr() {
        let script_text = "plot \"-\" using (-$1):2 with lines\n1 10\n2 20\ne\n";
        let (script, mut diagnostics) = script::parse(script_text).unwrap();
        let limits = SourceLimits::default();
        let path = std::path::Path::new("/tmp/t.gnu");
        let ctx = DataContext::new(&script, path, script_text, &limits, &mut diagnostics).unwrap();
        let v = build(&script, &ctx, &mut diagnostics).unwrap();
        let x0 = v["series"][0]["data"][0][0].as_f64().unwrap();
        let x1 = v["series"][0]["data"][1][0].as_f64().unwrap();
        assert!((x0 - (-1.0)).abs() < 1e-6, "{x0}");
        assert!((x1 - (-2.0)).abs() < 1e-6, "{x1}");

        let bad = "plot \"-\" using ($1+$2):2 with lines\n1 10\ne\n";
        let (script, mut diagnostics) = script::parse(bad).unwrap();
        let ctx = DataContext::new(&script, path, bad, &limits, &mut diagnostics).unwrap();
        let err = build(&script, &ctx, &mut diagnostics).unwrap_err();
        assert_eq!(err.code, "source.gnu-using");
    }

    #[test]
    fn gnu_external_data_failure_modes() {
        let fixtures = fixtures_dir();
        let script_path = fixtures.join("sources/gnu/fT_vs_ic_WE0_plot.gnu");

        // Missing external file -> source.gnu-data.
        let script_text = "plot \"nope-missing.dat\" using 1:2 with lines\n";
        let (script, mut diagnostics) = script::parse(script_text).expect("parse");
        let limits = SourceLimits::default();
        let ctx = DataContext::new(
            &script,
            &script_path,
            script_text,
            &limits,
            &mut diagnostics,
        )
        .expect("context");
        let err = ctx.blocks_for(0, &mut diagnostics).unwrap_err();
        assert_eq!(err.code, "source.gnu-data");
        assert!(err.message.contains("cannot read data file"));

        // Over-cap: point at an existing file but with a tiny byte limit.
        let script_text = "plot \"Cbc_vs_LE0_plot.gnu\" using 1:2 with lines\n";
        let (script2, mut d2) = script::parse(script_text).unwrap();
        let tiny = SourceLimits { max_bytes: 10 };
        let ctx2 = DataContext::new(&script2, &script_path, script_text, &tiny, &mut d2).unwrap();
        let err = ctx2.blocks_for(0, &mut d2).unwrap_err();
        assert_eq!(err.code, "source.too-large");

        // Successful external read from an existing fixture file.
        let script_text = "plot \"Cbc_vs_LE0_plot.gnu\" using 1:2 with lines\n";
        let (script3, mut d3) = script::parse(script_text).unwrap();
        let ctx3 = DataContext::new(&script3, &script_path, script_text, &limits, &mut d3).unwrap();
        let blocks = ctx3.blocks_for(0, &mut d3).expect("read ok");
        assert!(!blocks.is_empty());
    }
}
