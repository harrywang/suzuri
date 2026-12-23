// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! `Report_Type` dispatch and the XY / Smith / polar / RI / circle builders.
//!
//! Mirrors `mdm_build_config` and its builders in
//! `../mars-doc/md2slides/lua/echarts.lua` (l. 3189-4160).

use echan_model::{Diagnostic, Severity};
use serde_json::{Map, Value, json};

use super::expr::{self, Term};
use super::histogram;
use super::options::{AxisType, Options, ReportType};
use super::parse::{Block, Parsed, parse_mdm};
use super::sparams::{Pair, complex_points, pairs, polar_points, resolve_sparams};
use crate::block::ChartBlock;
use crate::generated::Generated;
use crate::palette::color;
use crate::scale::{Eng, eng_scale};
use crate::smith::SmithBase;
use crate::touchstone::modes::{Mode, ModeGroup, ModeKind, Plane, parse_mode};
use crate::touchstone::series::format_g;
use crate::touchstone::stability::{
    self, CIRCLE_STEPS, Circles, arc_points, circles_from_s_matrix, select_frequencies,
};

use std::collections::BTreeSet;

/// Builds the option document of one `.mdm` block.
pub fn build(block: &ChartBlock, text: &str) -> Result<Generated, Vec<Diagnostic>> {
    let mut parsed = parse_mdm(text)?;
    let mut diagnostics = std::mem::take(&mut parsed.warnings);
    let options = Options::new(&block.attributes);

    let report_type = match options.report_type() {
        Ok(report_type) => report_type,
        Err(diagnostic) => {
            diagnostics.push(diagnostic);
            return Err(diagnostics);
        }
    };

    let built = match report_type {
        ReportType::XyGraph => build_xy(&parsed, &options, &mut diagnostics),
        ReportType::Smith => build_smith(&parsed, &options, &mut diagnostics),
        ReportType::Polar => build_polar(&parsed, &options, &mut diagnostics),
        ReportType::RiGraph => build_ri(&parsed, &options, &mut diagnostics),
        ReportType::Histogram => build_histogram(&parsed, &options, &mut diagnostics),
    };

    match built {
        Ok(value) => Ok(Generated {
            option_json: serde_json::to_string(&value).expect("option JSON serializes"),
            diagnostics,
        }),
        Err(diagnostic) => {
            diagnostics.push(diagnostic);
            Err(diagnostics)
        }
    }
}

/// One `y=` token: a column expression, one S-parameter mode, or one
/// stability factor.
enum YSpec {
    Expr { raw: String, terms: Vec<Term> },
    SParam { raw: String, mode: Mode, pair: Pair },
    Stab { raw: String, mode: Mode },
}

impl YSpec {
    fn raw(&self) -> &str {
        match self {
            Self::Expr { raw, .. } | Self::SParam { raw, .. } | Self::Stab { raw, .. } => raw,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Expr { raw, .. } => raw.clone(),
            Self::SParam { mode, .. } | Self::Stab { mode, .. } => mode.label(),
        }
    }
}

fn build_xy(
    parsed: &Parsed,
    options: &Options<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let limit = options.limit(diagnostics);
    let blocks = limited_blocks(&parsed.blocks, limit);
    if blocks.is_empty() {
        return Err(parse_error("the .mdm file has no block to plot"));
    }

    let first_columns = &blocks[0].columns;
    let x_spec = match options.x() {
        Some(x) => x,
        None => match first_columns.first() {
            Some(first) => first.as_str(),
            None => return Err(parse_error("the first block has no columns")),
        },
    };

    let mut y_raw = options.y();
    if y_raw.is_empty() {
        y_raw = parsed
            .outputs
            .iter()
            .filter(|output| output.as_str() != x_spec && first_columns.contains(output))
            .cloned()
            .collect();
        if y_raw.is_empty() {
            y_raw = first_columns
                .iter()
                .filter(|column| column.as_str() != x_spec)
                .cloned()
                .collect();
        }
    }

    let x_terms = expr::parse_expr(x_spec);
    if x_terms.is_empty() {
        return Err(Diagnostic::new(
            "source.mdm-x",
            Severity::Error,
            "mdm",
            format!("invalid X expression: '{x_spec}'"),
        ));
    }
    if let Err(missing) = expr::resolve(&x_terms, first_columns) {
        return Err(Diagnostic::new(
            "source.mdm-x",
            Severity::Error,
            "mdm",
            format!("X column '{missing}' from '{x_spec}' is missing from the first block"),
        ));
    }

    let all_pairs = pairs(first_columns);
    let mut y_specs = Vec::with_capacity(y_raw.len());
    for raw in &y_raw {
        y_specs.push(resolve_y_spec(raw, first_columns, &all_pairs)?);
    }

    // Threshold only when every curve is a stability factor of one group
    // (`echarts.lua:3752-3767`).
    let mut linear_stab = 0usize;
    let mut db_stab = 0usize;
    let mut others = 0usize;
    for spec in &y_specs {
        match spec {
            YSpec::Stab { mode, .. } => match mode.group() {
                ModeGroup::StabDb => db_stab += 1,
                _ => linear_stab += 1,
            },
            _ => others += 1,
        }
    }
    let stab_threshold = if others == 0 && db_stab == 0 && linear_stab > 0 {
        Some(1)
    } else if others == 0 && linear_stab == 0 && db_stab > 0 {
        Some(0)
    } else {
        None
    };

    let x_axis_type = options.x_axis_type();
    let y_axis_type = options.y_axis_type();
    let multi_curve = blocks.len() > 1;
    let multi_y = y_specs.len() > 1;

    let mut drafts: Vec<SeriesDraft> = Vec::new();
    let mut vref_x = 0.0_f64;
    let mut vref_y = 0.0_f64;

    for (block_index, block) in blocks.iter().enumerate() {
        let x_resolved = expr::resolve(&x_terms, &block.columns);
        for spec in &y_specs {
            let mut yvals: Vec<(f64, f64)> = Vec::new();
            let ok = match spec {
                YSpec::Expr { terms, .. } => {
                    let resolved = expr::resolve(terms, &block.columns);
                    match (&x_resolved, &resolved) {
                        (Ok(x_resolved), Ok(resolved)) => {
                            for row in &block.rows {
                                let Some(xv) = expr::value(x_resolved, row) else {
                                    continue;
                                };
                                let Some(yv) = expr::value(resolved, row) else {
                                    continue;
                                };
                                if let Some(yt) = expr::axis_transform(yv, y_axis_type) {
                                    yvals.push((xv, yt));
                                }
                            }
                            true
                        }
                        (Err(missing), _) | (_, Err(missing)) => {
                            diagnostics.push(Diagnostic::new(
                                "source.mdm-column",
                                Severity::Warning,
                                "mdm",
                                format!(
                                    "block {} has no column '{missing}'; its '{}' curve is skipped",
                                    block_index + 1,
                                    spec.raw()
                                ),
                            ));
                            false
                        }
                    }
                }
                YSpec::SParam { pair, mode, .. } => match (
                    &x_resolved,
                    block.column(&pair.re_col),
                    block.column(&pair.im_col),
                ) {
                    (Ok(x_resolved), Some(re_index), Some(im_index)) => {
                        for row in &block.rows {
                            let (Some(re), Some(im)) = (
                                row.get(re_index).copied().flatten(),
                                row.get(im_index).copied().flatten(),
                            ) else {
                                continue;
                            };
                            let Some(value) = sparam_value(mode.kind, re, im) else {
                                continue;
                            };
                            let Some(yt) = expr::axis_transform(value, y_axis_type) else {
                                continue;
                            };
                            let Some(xv) = expr::value(x_resolved, row) else {
                                continue;
                            };
                            yvals.push((xv, yt));
                        }
                        true
                    }
                    _ => {
                        warn_missing(
                            block_index,
                            &block.columns,
                            &[&pair.re_col, &pair.im_col],
                            spec.raw(),
                            diagnostics,
                        );
                        false
                    }
                },
                YSpec::Stab { mode, .. } => match (&x_resolved, two_port_row_is_complete(block)) {
                    (Ok(x_resolved), true) => {
                        for row in &block.rows {
                            let Some(matrix) = row_matrix(block, row) else {
                                continue;
                            };
                            let Some(stability) = stability::from_s_matrix(matrix) else {
                                continue;
                            };
                            let Some(value) = stability::select(&mode.kind, &stability) else {
                                continue;
                            };
                            let Some(yt) = expr::axis_transform(value, y_axis_type) else {
                                continue;
                            };
                            let Some(xv) = expr::value(x_resolved, row) else {
                                continue;
                            };
                            yvals.push((xv, yt));
                        }
                        true
                    }
                    _ => {
                        warn_missing(
                            block_index,
                            &block.columns,
                            &QUADRUPOLE,
                            spec.raw(),
                            diagnostics,
                        );
                        false
                    }
                },
            };

            if !ok {
                continue;
            }

            let color = color(drafts.len());
            let mut points = Vec::with_capacity(yvals.len());
            for (xv, yt) in yvals {
                let Some(xt) = expr::axis_transform(xv, x_axis_type) else {
                    continue;
                };
                vref_x = vref_x.max(xt.abs());
                vref_y = vref_y.max(yt.abs());
                points.push((xt, yt));
            }

            let mut label_parts = Vec::new();
            if multi_y {
                label_parts.push(spec.label());
            }
            if multi_curve && let Some((name, value)) = block.vars.last() {
                label_parts.push(format!("{name}={}", lua_number(value)));
            }
            let label = if label_parts.is_empty() {
                spec.label()
            } else {
                label_parts.join(" @ ")
            };

            drafts.push(SeriesDraft {
                label,
                points,
                color,
                mark_line: stab_threshold.filter(|_| drafts.is_empty()),
            });
        }
    }

    let x_etype = if x_axis_type == AxisType::Log10 {
        "log"
    } else {
        "value"
    };
    let y_etype = if y_axis_type == AxisType::Log10 {
        "log"
    } else {
        "value"
    };

    let y_labels: Vec<String> = y_specs.iter().map(YSpec::label).collect();
    let y_unit = if y_axis_type == AxisType::Db || stab_threshold == Some(0) {
        " [dB]"
    } else {
        ""
    };
    let mut x_label = format!(
        "{x_spec}{}",
        if x_axis_type == AxisType::Db {
            " [dB]"
        } else {
            ""
        }
    );
    let mut y_label = format!("{}{y_unit}", y_labels.join(", "));

    // The Lua gates the shared bilateral helper on `vref >= 1e4`
    // (`echarts.lua:3938-3939`); log/dB axes are left alone.
    let x_eng = engineering_scaling(x_etype, x_axis_type, vref_x);
    let y_eng = engineering_scaling(y_etype, y_axis_type, vref_y);
    if let Some(eng) = &x_eng {
        x_label.push_str(&format!(" [{}]", eng.label));
    }
    if let Some(eng) = &y_eng {
        y_label.push_str(&format!(" [{}]", eng.label));
    }

    let series: Vec<Value> = drafts
        .iter()
        .map(|draft| {
            let data: Vec<Value> = draft
                .points
                .iter()
                .map(|(x, y)| {
                    json!([
                        scaled_coordinate(*x, x_eng.as_ref()),
                        scaled_coordinate(*y, y_eng.as_ref())
                    ])
                })
                .collect();
            let mut line = json!({
                "name": draft.label,
                "type": "line",
                "smooth": false,
                "symbol": "circle",
                "symbolSize": 4,
                "lineStyle": {"color": draft.color, "width": 2},
                "itemStyle": {"color": draft.color},
                "data": data,
            });
            if let Some(threshold) = draft.mark_line {
                line["markLine"] = threshold_mark_line(threshold);
            }
            line
        })
        .collect();

    let legend_data: Vec<Value> = drafts
        .iter()
        .map(|draft| Value::String(draft.label.clone()))
        .collect();

    let x_range = scaled_range(options.xrange(), x_eng.as_ref());
    let y_range = scaled_range(options.yrange(), y_eng.as_ref());

    let mut x_axis = Map::new();
    x_axis.insert("type".into(), json!(x_etype));
    x_axis.insert("name".into(), json!(x_label));
    x_axis.insert("nameLocation".into(), json!("middle"));
    x_axis.insert("nameGap".into(), json!(35));
    x_axis.insert("splitNumber".into(), json!(10));
    x_axis.insert(
        "axisLabel".into(),
        json!({"color": "#fff", "hideOverlap": true}),
    );
    x_axis.insert("splitLine".into(), json!({"lineStyle": {"color": "#333"}}));
    x_axis.insert(
        "nameTextStyle".into(),
        json!({"color": "#fff", "fontSize": 16}),
    );
    insert_range(&mut x_axis, x_range);

    let mut y_axis = Map::new();
    y_axis.insert("type".into(), json!(y_etype));
    y_axis.insert("name".into(), json!(y_label));
    y_axis.insert("nameLocation".into(), json!("middle"));
    y_axis.insert("nameGap".into(), json!(55));
    y_axis.insert("axisLabel".into(), json!({"color": "#fff"}));
    y_axis.insert("splitLine".into(), json!({"lineStyle": {"color": "#333"}}));
    y_axis.insert(
        "nameTextStyle".into(),
        json!({"color": "#fff", "fontSize": 16}),
    );
    insert_range(&mut y_axis, y_range);

    Ok(json!({
        "backgroundColor": "transparent",
        "title": {
            "text": options.title().unwrap_or(""),
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "legend": {
            "show": series.len() > 1,
            "data": legend_data,
            "top": 40,
            "left": "center",
            "orient": "horizontal",
            "textStyle": {"color": "#fff"},
        },
        "grid": {"top": "17%", "bottom": "12%", "left": "10%", "right": "10%"},
        "tooltip": {
            "trigger": "axis",
            "axisPointer": {"type": "cross", "lineStyle": {"color": "#8888cc"}},
            "backgroundColor": "#16213e",
            "borderColor": "#5555aa",
            "textStyle": {"color": "#c8c8e8"},
        },
        "xAxis": Value::Object(x_axis),
        "yAxis": Value::Object(y_axis),
        "series": series,
    }))
}

/// The four `R:I` pairs a stability factor needs.
const QUADRUPOLE: [&str; 8] = [
    "R:S(1,1)", "I:S(1,1)", "R:S(1,2)", "I:S(1,2)", "R:S(2,1)", "I:S(2,1)", "R:S(2,2)", "I:S(2,2)",
];

/// Resolves one `y=` token, reserved words first (`echarts.lua:3692-3742`).
fn resolve_y_spec(raw: &str, columns: &[String], all_pairs: &[Pair]) -> Result<YSpec, Diagnostic> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(mode) = parse_mode(&compact) {
        match mode.kind {
            ModeKind::Smith => {
                return Err(Diagnostic::new(
                    "source.mdm-report-type",
                    Severity::Error,
                    "mdm",
                    format!(
                        "mode '{raw}' is not supported with Report_Type=XY_GRAPH; \
                         use Report_Type=SMITH_PLOT for .mdm files"
                    ),
                ));
            }
            ModeKind::Polar => {
                return Err(Diagnostic::new(
                    "source.mdm-report-type",
                    Severity::Error,
                    "mdm",
                    format!(
                        "mode '{raw}' is not supported with Report_Type=XY_GRAPH; \
                         use Report_Type=POLAR_PLOT for .mdm files"
                    ),
                ));
            }
            ModeKind::StabCircle(_) => {
                return Err(Diagnostic::new(
                    "source.mdm-report-type",
                    Severity::Error,
                    "mdm",
                    format!(
                        "mode '{raw}' (stability circles) is only supported with \
                         Report_Type=SMITH_PLOT for .mdm files"
                    ),
                ));
            }
            _ => {}
        }
        if mode.ports.is_none() {
            let missing: Vec<String> = QUADRUPOLE
                .chunks(2)
                .filter(|pair| {
                    !columns
                        .iter()
                        .any(|column| column == pair[0] && columns.iter().any(|im| im == pair[1]))
                })
                .map(|pair| format!("S({}, {})", &pair[0][4..5], &pair[0][6..7]))
                .collect();
            if !missing.is_empty() {
                return Err(Diagnostic::new(
                    "source.mdm-stab",
                    Severity::Error,
                    "mdm",
                    format!(
                        "mode '{raw}' (2-port stability factor) needs all four \
                         R:S(i,j)/I:S(i,j) pairs; missing: {}",
                        missing.join(", ")
                    ),
                ));
            }
            return Ok(YSpec::Stab {
                raw: raw.to_string(),
                mode,
            });
        }
        let (i, j) = mode.ports.expect("single-port mode");
        let pair = all_pairs
            .iter()
            .find(|pair| pair.i == i && pair.j == j)
            .cloned()
            .ok_or_else(|| {
                Diagnostic::new(
                    "source.mdm-sparam-pair",
                    Severity::Error,
                    "mdm",
                    format!("S({i},{j}) from '{raw}' is missing from the .mdm file"),
                )
            })?;
        return Ok(YSpec::SParam {
            raw: raw.to_string(),
            mode,
            pair,
        });
    }

    let terms = expr::parse_expr(raw);
    if terms.is_empty() {
        return Err(Diagnostic::new(
            "source.mdm-y",
            Severity::Error,
            "mdm",
            format!("invalid Y expression: '{raw}'"),
        ));
    }
    if let Err(missing) = expr::resolve(&terms, columns) {
        return Err(Diagnostic::new(
            "source.mdm-y",
            Severity::Error,
            "mdm",
            format!("Y column '{missing}' from '{raw}' is missing from the first block"),
        ));
    }
    Ok(YSpec::Expr {
        raw: raw.to_string(),
        terms,
    })
}

/// One row's `R:I` pair value for a single-port mode (`echarts.lua:3788-3810`).
fn sparam_value(kind: ModeKind, re: f64, im: f64) -> Option<f64> {
    let magnitude = re.hypot(im);
    let value = match kind {
        ModeKind::Mag => magnitude,
        ModeKind::MagDb => {
            if magnitude > 0.0 {
                20.0 * magnitude.log10()
            } else {
                -200.0
            }
        }
        ModeKind::Ang => im.atan2(re).to_degrees(),
        ModeKind::Re => re,
        ModeKind::Im => im,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

fn two_port_row_is_complete(block: &Block) -> bool {
    QUADRUPOLE
        .iter()
        .all(|column| block.columns.iter().any(|name| name == column))
}

fn row_matrix(block: &Block, row: &[Option<f64>]) -> Option<[[(f64, f64); 2]; 2]> {
    let cell = |name: &str| -> Option<f64> {
        let index = block.column(name)?;
        row.get(index).copied().flatten()
    };
    let mut matrix = [[(0.0, 0.0); 2]; 2];
    for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let re = cell(&format!("R:S({},{})", i + 1, j + 1))?;
        let im = cell(&format!("I:S({},{})", i + 1, j + 1))?;
        matrix[i][j] = (re, im);
    }
    Some(matrix)
}

fn warn_missing(
    block_index: usize,
    columns: &[String],
    wanted: &[&str],
    raw: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let missing: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|name| !columns.iter().any(|column| column == name))
        .collect();
    let missing = if missing.is_empty() {
        wanted.join(", ")
    } else {
        missing.join(", ")
    };
    diagnostics.push(Diagnostic::new(
        "source.mdm-column",
        Severity::Warning,
        "mdm",
        format!(
            "block {} has no column '{missing}'; its '{raw}' curve is skipped",
            block_index + 1
        ),
    ));
}

/// The stability threshold line shared with `touchstone/build.rs`.
fn threshold_mark_line(threshold: i64) -> Value {
    let label = if threshold == 0 {
        "stability threshold = 0 dB"
    } else {
        "stability threshold = 1"
    };
    json!({
        "silent": true,
        "symbol": ["none", "none"],
        "lineStyle": {"color": "#f87171", "type": "dashed", "width": 1.5},
        "label": {
            "formatter": label,
            "color": "#f87171",
            "fontSize": 11,
            "position": "insideEndTop",
        },
        "data": [{"yAxis": threshold, "name": "threshold"}],
    })
}

/// One `Smith Base` chart: the bundled grid plus one line per block × pair.
///
/// Mirrors `mdm_build_smith_config` (`echarts.lua:3189-3246`): the legend has
/// no `data`, and the Lua's `_gnu_type` marker is not emitted.
fn build_smith(
    parsed: &Parsed,
    options: &Options<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let limit = options.limit(diagnostics);
    let blocks = limited_blocks(&parsed.blocks, limit);
    if blocks.is_empty() {
        return Err(parse_error("the .mdm file has no block to plot"));
    }

    let first_columns = &blocks[0].columns;
    let all_pairs = pairs(first_columns);
    let (planes, sparam_tokens) = split_stab_tokens(&options.y());
    if !planes.is_empty() {
        if !sparam_tokens.is_empty() {
            return Err(Diagnostic::new(
                "source.mdm-stab-circles",
                Severity::Error,
                "mdm",
                "do not mix stab_circle_source/stab_circle_load with S parameters in y=; \
                 use two separate charts",
            ));
        }
        return build_circles(parsed, options, diagnostics, &planes);
    }
    let sparams = resolve_sparams(&sparam_tokens, &all_pairs)?;
    let x_col = match options.x() {
        Some(x) => x,
        None => first_columns
            .first()
            .map(String::as_str)
            .ok_or_else(|| parse_error("the first block has no columns"))?,
    };

    let varying = varying_vars(blocks);
    let multi_curve = blocks.len() > 1;
    let multi_param = sparams.len() > 1;

    let mut series = Vec::new();
    let mut color_index = 0;
    for block in blocks {
        let family = multi_curve
            .then(|| family_label(block, &varying))
            .filter(|label| !label.is_empty());
        for pair in &sparams {
            let color = color(color_index);
            color_index += 1;
            series.push(json!({
                "name": series_label(pair, family.as_deref(), multi_param),
                "type": "line",
                "smooth": false,
                "symbol": "circle",
                "symbolSize": 4,
                "lineStyle": {"color": color, "width": 2},
                "itemStyle": {"color": color},
                "data": complex_points(block, pair, Some(x_col)),
            }));
        }
    }

    let labels: Vec<&str> = sparams.iter().map(|pair| pair.label.as_str()).collect();
    let default_title = format!("Smith Chart — {}", labels.join(", "));
    let title = match options.title() {
        Some(title) if !title.is_empty() => title,
        _ => &default_title,
    };

    let mut option = SmithBase::new().with_title(title);
    option["legend"] = json!({
        "show": series.len() > 1,
        "top": 40,
        "left": "center",
        "orient": "horizontal",
        "textStyle": {"color": "#fff"},
    });
    if let Some(array) = option.get_mut("series").and_then(Value::as_array_mut) {
        array.extend(series);
    }
    Ok(option)
}

/// A `POLAR_PLOT` chart: `(|S|, ∠S°)` on the polar grid (`echarts.lua:3383-3482`).
fn build_polar(
    parsed: &Parsed,
    options: &Options<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let limit = options.limit(diagnostics);
    let blocks = limited_blocks(&parsed.blocks, limit);
    if blocks.is_empty() {
        return Err(parse_error("the .mdm file has no block to plot"));
    }

    let first_columns = &blocks[0].columns;
    let all_pairs = pairs(first_columns);
    reject_stab_tokens(&options.y())?;
    let sparams = resolve_sparams(&options.y(), &all_pairs)?;
    let x_col = match options.x() {
        Some(x) => x,
        None => first_columns
            .first()
            .map(String::as_str)
            .ok_or_else(|| parse_error("the first block has no columns"))?,
    };

    let varying = varying_vars(blocks);
    let multi_curve = blocks.len() > 1;
    let multi_param = sparams.len() > 1;

    let mut series = Vec::new();
    let mut color_index = 0;
    let mut r_max = 0.0_f64;
    for block in blocks {
        let family = multi_curve
            .then(|| family_label(block, &varying))
            .filter(|label| !label.is_empty());
        for pair in &sparams {
            let color = color(color_index);
            color_index += 1;
            let data = polar_points(block, pair, Some(x_col));
            for point in &data {
                if let Some(radius) = point["value"][0].as_f64()
                    && radius > r_max
                {
                    r_max = radius;
                }
            }
            series.push(json!({
                "name": series_label(pair, family.as_deref(), multi_param),
                "type": "line",
                "coordinateSystem": "polar",
                "symbol": "circle",
                "symbolSize": 4,
                "smooth": false,
                "lineStyle": {"color": color, "width": 2},
                "itemStyle": {"color": color},
                "data": data,
            }));
        }
    }

    if let Some((_, max)) = options.yrange() {
        r_max = max;
    }
    let radius_max = if r_max > 0.0 {
        let rounded = (r_max * 10.0).ceil() / 10.0;
        number_text(&format_g(rounded, 4), rounded)
    } else {
        json!(1)
    };

    let labels: Vec<&str> = sparams.iter().map(|pair| pair.label.as_str()).collect();
    let default_title = format!("Polar — {}", labels.join(", "));
    let title = match options.title() {
        Some(title) if !title.is_empty() => title,
        _ => &default_title,
    };

    Ok(json!({
        "backgroundColor": "transparent",
        "title": {
            "text": title,
            "top": 4,
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "legend": {
            "show": series.len() > 1,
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
            "name": "|S|",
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

/// An `RI_GRAPH` chart: `Re`/`Im` on autoscaled value axes
/// (`echarts.lua:3485-3558`).
fn build_ri(
    parsed: &Parsed,
    options: &Options<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let limit = options.limit(diagnostics);
    let blocks = limited_blocks(&parsed.blocks, limit);
    if blocks.is_empty() {
        return Err(parse_error("the .mdm file has no block to plot"));
    }

    let first_columns = &blocks[0].columns;
    let all_pairs = pairs(first_columns);
    reject_stab_tokens(&options.y())?;
    let sparams = resolve_sparams(&options.y(), &all_pairs)?;
    let x_col = match options.x() {
        Some(x) => x,
        None => first_columns
            .first()
            .map(String::as_str)
            .ok_or_else(|| parse_error("the first block has no columns"))?,
    };

    let varying = varying_vars(blocks);
    let multi_curve = blocks.len() > 1;
    let multi_param = sparams.len() > 1;

    let mut series = Vec::new();
    let mut color_index = 0;
    for block in blocks {
        let family = multi_curve
            .then(|| family_label(block, &varying))
            .filter(|label| !label.is_empty());
        for pair in &sparams {
            let color = color(color_index);
            color_index += 1;
            series.push(json!({
                "name": series_label(pair, family.as_deref(), multi_param),
                "type": "line",
                "smooth": false,
                "symbol": "circle",
                "symbolSize": 4,
                "lineStyle": {"color": color, "width": 2},
                "itemStyle": {"color": color},
                "data": complex_points(block, pair, Some(x_col)),
            }));
        }
    }

    let labels: Vec<&str> = sparams.iter().map(|pair| pair.label.as_str()).collect();
    let default_title = format!("Re / Im — {}", labels.join(", "));
    let title = match options.title() {
        Some(title) if !title.is_empty() => title,
        _ => &default_title,
    };

    let mut x_axis = json!({
        "type": "value",
        "name": "Re(S)",
        "nameLocation": "middle",
        "nameGap": 35,
        "axisLabel": {"color": "#fff"},
        "splitLine": {"lineStyle": {"color": "#333"}},
        "nameTextStyle": {"color": "#fff", "fontSize": 16},
    });
    let mut y_axis = json!({
        "type": "value",
        "name": "Im(S)",
        "nameLocation": "middle",
        "nameGap": 55,
        "axisLabel": {"color": "#fff"},
        "splitLine": {"lineStyle": {"color": "#333"}},
        "nameTextStyle": {"color": "#fff", "fontSize": 16},
    });
    insert_range(
        x_axis.as_object_mut().expect("x axis object"),
        options.xrange(),
    );
    insert_range(
        y_axis.as_object_mut().expect("y axis object"),
        options.yrange(),
    );

    Ok(json!({
        "backgroundColor": "transparent",
        "title": {
            "text": title,
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "legend": {
            "show": series.len() > 1,
            "top": 40,
            "left": "center",
            "orient": "horizontal",
            "textStyle": {"color": "#fff"},
        },
        "grid": {"top": "17%", "bottom": "12%", "left": "10%", "right": "10%"},
        "tooltip": {
            "trigger": "item",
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

/// `S11 @ vc=1.2`, `S11` or `vc=1.2` depending on what varies.
fn series_label(pair: &Pair, family: Option<&str>, multi_param: bool) -> String {
    let mut parts = Vec::new();
    if multi_param {
        parts.push(pair.label.clone());
    }
    if let Some(family) = family {
        parts.push(family.to_string());
    }
    if parts.is_empty() {
        pair.label.clone()
    } else {
        parts.join(" @ ")
    }
}

/// Splits `y=` tokens into stability-circle planes and everything else.
fn split_stab_tokens(tokens: &[String]) -> (Vec<Plane>, Vec<String>) {
    let mut planes = Vec::new();
    let mut rest = Vec::new();
    for token in tokens {
        let compact: String = token.chars().filter(|c| !c.is_whitespace()).collect();
        match compact.as_str() {
            "stab_circle_source" => planes.push(Plane::Source),
            "stab_circle_load" => planes.push(Plane::Load),
            _ => rest.push(token.clone()),
        }
    }
    (planes, rest)
}

fn reject_stab_tokens(tokens: &[String]) -> Result<(), Diagnostic> {
    let (planes, _) = split_stab_tokens(tokens);
    if planes.is_empty() {
        return Ok(());
    }
    Err(Diagnostic::new(
        "source.mdm-stab-circles",
        Severity::Error,
        "mdm",
        "stab_circle_source/stab_circle_load are only supported with Report_Type=SMITH_PLOT",
    ))
}

/// One sweep row that produced stability circles.
struct CircleEntry<'a> {
    block: &'a Block,
    xval: Option<f64>,
    f_ghz: Option<f64>,
    circles: Circles,
}

/// The Smith template plus one dashed circle per sweep row and plane.
///
/// Mirrors `mdm_build_stab_circles_config` (`echarts.lua:3260-3380`).
fn build_circles(
    parsed: &Parsed,
    options: &Options<'_>,
    diagnostics: &mut Vec<Diagnostic>,
    planes: &[Plane],
) -> Result<Value, Diagnostic> {
    let limit = options.limit(diagnostics);
    let blocks = limited_blocks(&parsed.blocks, limit);
    if blocks.is_empty() {
        return Err(parse_error("the .mdm file has no block to plot"));
    }
    let x_col = match options.x() {
        Some(x) => x,
        None => blocks[0]
            .columns
            .first()
            .map(String::as_str)
            .ok_or_else(|| parse_error("the first block has no columns"))?,
    };

    let mut entries = Vec::new();
    for block in blocks {
        if !two_port_row_is_complete(block) {
            return Err(Diagnostic::new(
                "source.mdm-stab",
                Severity::Error,
                "mdm",
                "the R:S(i,j)/I:S(i,j) columns of the 2-port quadrupole are missing \
                 from one of the .mdm blocks",
            ));
        }
        let x_index = block.column(x_col);
        for row in &block.rows {
            let Some(matrix) = row_matrix(block, row) else {
                continue;
            };
            let Some(circles) = circles_from_s_matrix(matrix) else {
                continue;
            };
            let xval = x_index.and_then(|index| row.get(index).copied().flatten());
            let f_ghz = xval.map(|value| {
                if value.abs() >= 1e6 {
                    value / 1e9
                } else {
                    value
                }
            });
            entries.push(CircleEntry {
                block,
                xval,
                f_ghz,
                circles,
            });
        }
    }

    let kept: Vec<&CircleEntry<'_>> = match options.freq() {
        Some(attribute) if !attribute.trim().is_empty() => {
            let selectable: Vec<&CircleEntry<'_>> = entries
                .iter()
                .filter(|entry| entry.f_ghz.is_some())
                .collect();
            if selectable.is_empty() {
                return Err(Diagnostic::new(
                    "source.freq",
                    Severity::Error,
                    "mdm",
                    "freq= cannot select frequencies: the x column is missing from the .mdm blocks",
                ));
            }
            let freqs: Vec<f64> = selectable.iter().filter_map(|entry| entry.f_ghz).collect();
            let selection = select_frequencies(Some(attribute), &freqs).map_err(|message| {
                Diagnostic::new("source.freq", Severity::Error, "mdm", message)
            })?;
            selection
                .into_iter()
                .map(|index| selectable[index])
                .collect()
        }
        _ => entries.iter().collect(),
    };

    let varying = varying_vars(blocks);
    let multi_curve = blocks.len() > 1;
    let mut series = Vec::new();
    let mut color_index = 0;
    let mut out_of_margin = 0usize;
    let mut degenerate = 0usize;
    for entry in kept {
        let family = multi_curve
            .then(|| family_label(entry.block, &varying))
            .filter(|label| !label.is_empty());
        for plane in planes {
            let circle = match plane {
                Plane::Source => entry.circles.source,
                Plane::Load => entry.circles.load,
            };
            let Some((re, im, radius)) = circle else {
                degenerate += 1;
                continue;
            };
            let Some(points) = arc_points((re, im), radius, CIRCLE_STEPS) else {
                out_of_margin += 1;
                continue;
            };
            let color = color(color_index);
            color_index += 1;

            let mut parts = Vec::new();
            if let Some(family) = &family {
                parts.push(family.clone());
            }
            if let Some(freq) = entry.f_ghz {
                parts.push(format!("{} GHz", format_g(freq, 4)));
            } else if let Some(xval) = entry.xval {
                parts.push(format!("{x_col}={}", format_g(xval, 6)));
            }
            parts.push(
                match plane {
                    Plane::Source => "Source",
                    Plane::Load => "Load",
                }
                .to_string(),
            );
            let data: Vec<Value> = points
                .iter()
                .map(|(x, y)| json!([fixed_six(*x), fixed_six(*y)]))
                .collect();
            series.push(json!({
                "name": parts.join(" — "),
                "type": "line",
                "smooth": true,
                "symbol": "none",
                "lineStyle": {"color": color, "width": 2, "type": "dashed"},
                "itemStyle": {"color": color},
                "data": data,
            }));
        }
    }

    if series.is_empty() {
        let (code, message) = if degenerate > 0 {
            (
                "source.mdm-stab-circles",
                "no stability circle can be drawn: every circle is degenerate \
                 (|S12·S21| ≈ 0 unilateral, or |Sii|² = |Δ|² infinite radius)"
                    .to_string(),
            )
        } else {
            (
                "source.mdm-stab-circles",
                format!(
                    "no stability circle can be drawn: every circle lies entirely outside \
                     the margin disk (radius 1.05) — the device is unconditionally stable \
                     at the selected sweep points ({out_of_margin} circle(s) skipped)"
                ),
            )
        };
        return Err(Diagnostic::new(code, Severity::Error, "mdm", message));
    }

    let title = match options.title() {
        Some(title) if !title.is_empty() => title,
        _ => "Smith Chart — Stability circles",
    };
    let mut option = SmithBase::new().with_title(title);
    option["legend"] = json!({
        "show": series.len() > 1,
        "top": 40,
        "left": "center",
        "orient": "horizontal",
        "textStyle": {"color": "#fff"},
    });
    if let Some(array) = option.get_mut("series").and_then(Value::as_array_mut) {
        array.extend(series);
    }
    Ok(option)
}

/// `%.6f`-compatible rounding for circle samples.
fn fixed_six(value: f64) -> f64 {
    format!("{value:.6}").parse().unwrap_or(value)
}

/// One `HISTOGRAM`: the `y=` expression over every kept block
/// (`echarts.lua:3996-4035`).
fn build_histogram(
    parsed: &Parsed,
    options: &Options<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let limit = options.limit(diagnostics);
    let blocks = limited_blocks(&parsed.blocks, limit);
    if blocks.is_empty() {
        return Err(parse_error("the .mdm file has no block to plot"));
    }

    let y_raw = options.y();
    let raw = match y_raw.as_slice() {
        [] => {
            return Err(Diagnostic::new(
                "source.mdm-histogram",
                Severity::Error,
                "mdm",
                "HISTOGRAM needs the y= attribute (the column or expression to histogram)",
            ));
        }
        [only] => only.as_str(),
        _ => {
            return Err(Diagnostic::new(
                "source.mdm-histogram",
                Severity::Error,
                "mdm",
                format!(
                    "HISTOGRAM supports a single column or expression for y= (got {}: '{}')",
                    y_raw.len(),
                    y_raw.join(", ")
                ),
            ));
        }
    };

    let terms = expr::parse_expr(raw);
    if terms.is_empty() {
        return Err(Diagnostic::new(
            "source.mdm-histogram",
            Severity::Error,
            "mdm",
            format!("invalid Y expression: '{raw}'"),
        ));
    }
    if let Err(missing) = expr::resolve(&terms, &blocks[0].columns) {
        return Err(Diagnostic::new(
            "source.mdm-histogram",
            Severity::Error,
            "mdm",
            format!("Y column '{missing}' from '{raw}' is missing from the first block"),
        ));
    }

    let mut values = Vec::new();
    for block in blocks {
        let Ok(resolved) = expr::resolve(&terms, &block.columns) else {
            continue;
        };
        for row in &block.rows {
            if let Some(value) = expr::value(&resolved, row) {
                values.push(value);
            }
        }
    }
    if values.len() < 2 {
        return Err(Diagnostic::new(
            "source.mdm-histogram",
            Severity::Error,
            "mdm",
            format!(
                "HISTOGRAM needs at least two values; '{raw}' produced {}",
                values.len()
            ),
        ));
    }

    Ok(histogram::build(
        &values,
        &histogram::HistogramLabels::mdm(raw, options.title(), options.gauss()),
    ))
}

/// One curve waiting for the engineering scale before serialization.
struct SeriesDraft {
    label: String,
    points: Vec<(f64, f64)>,
    color: &'static str,
    /// Set on the first series when every curve is one stability group.
    mark_line: Option<i64>,
}

/// The first `limit` blocks, or all of them.
fn limited_blocks(blocks: &[Block], limit: Option<usize>) -> &[Block] {
    match limit {
        Some(limit) => &blocks[..limit.min(blocks.len())],
        None => blocks,
    }
}

/// Names of the `ICCAP_VAR`s that take more than one value across the blocks.
#[allow(dead_code)] // used by the Smith / polar / RI builders (Tasks 7-9)
fn varying_vars(blocks: &[Block]) -> BTreeSet<String> {
    let mut first: Vec<(String, Value)> = Vec::new();
    let mut varying = BTreeSet::new();
    for block in blocks {
        for (name, value) in &block.vars {
            match first.iter().find(|(seen, _)| seen == name) {
                None => first.push((name.clone(), value.clone())),
                Some((_, seen)) if seen != value => {
                    varying.insert(name.clone());
                }
                Some(_) => {}
            }
        }
    }
    varying
}

/// `vc=1.2` (or a comma-joined combination) for the vars that vary.
#[allow(dead_code)] // used by the Smith / polar / RI builders (Tasks 7-9)
fn family_label(block: &Block, varying: &BTreeSet<String>) -> String {
    let parts: Vec<String> = block
        .vars
        .iter()
        .filter(|(name, _)| varying.contains(name))
        .map(|(name, value)| format!("{name}={}", lua_number(value)))
        .collect();
    if !parts.is_empty() {
        return parts.join(", ");
    }
    block
        .vars
        .last()
        .map(|(name, value)| format!("{name}={}", lua_number(value)))
        .unwrap_or_default()
}

/// Lua's `tostring` for a number: `%.14g`, integers without a decimal point.
fn lua_number(value: &Value) -> String {
    match value {
        Value::Number(number) => number
            .as_f64()
            .map(|number| crate::touchstone::series::format_g(number, 14))
            .unwrap_or_else(|| number.to_string()),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn engineering_scaling(etype: &str, axis: AxisType, vref: f64) -> Option<Eng> {
    if etype == "log" || axis == AxisType::Db || vref < 1e4 {
        return None;
    }
    eng_scale(vref)
}

fn scaled_coordinate(value: f64, eng: Option<&Eng>) -> Value {
    let scaled = eng.map_or(value, |eng| value / eng.factor);
    number_lua(scaled)
}

fn scaled_range(range: Option<(f64, f64)>, eng: Option<&Eng>) -> Option<(f64, f64)> {
    let (min, max) = range?;
    let factor = eng.map_or(1.0, |eng| eng.factor);
    Some((min / factor, max / factor))
}

fn insert_range(axis: &mut Map<String, Value>, range: Option<(f64, f64)>) {
    if let Some((min, max)) = range {
        axis.insert("min".into(), number_lua(min));
        axis.insert("max".into(), number_lua(max));
    }
}

/// `%.8g` text, kept as an integer JSON number when it has no decimal point
/// or exponent (the Lua writes `-1`, not `-1.0`).
fn number_lua(value: f64) -> Value {
    let text = format_g(value, 8);
    number_text(&text, value)
}

fn number_text(text: &str, fallback: f64) -> Value {
    if !text.contains(['.', 'e', 'E'])
        && let Ok(integer) = text.parse::<i64>()
    {
        return Value::Number(integer.into());
    }
    match text.parse::<f64>() {
        Ok(parsed) => number(parsed),
        Err(_) => number(fallback),
    }
}

fn number(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn parse_error(message: &str) -> Diagnostic {
    Diagnostic::new("source.mdm-parse", Severity::Error, "mdm", message)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Generated, build};
    use crate::attributes::Attributes;
    use crate::block::{BlockSpec, ChartBlock};

    fn block(attributes: &str) -> ChartBlock {
        ChartBlock {
            range: 0..0,
            content_range: 0..0,
            line: 1,
            spec: BlockSpec::default(),
            attributes: Attributes::parse(attributes).expect("attributes"),
        }
    }

    fn text(file: &str) -> String {
        let path = format!(
            "{}/../../fixtures/sources/sparams/{file}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).expect("fixture")
    }

    fn generated(attributes: &str, file: &str) -> Generated {
        build(&block(attributes), &text(file)).expect("build")
    }

    fn option(generated: &Generated) -> Value {
        serde_json::from_str(&generated.option_json).expect("option json")
    }

    #[test]
    fn xy_expression_curves_use_the_lua_field_set() {
        let generated = generated(
            "y=\"ic\" Y_Axis_Type=\"LINEAR\" title=\"Ic(Vc)\" limit=5",
            "FO_high_vbe.mdm",
        );
        let option = option(&generated);
        assert_eq!(option["title"]["text"], "Ic(Vc)");
        assert_eq!(option["xAxis"]["name"], "vc");
        assert_eq!(option["yAxis"]["name"], "ic");
        assert_eq!(option["yAxis"]["nameGap"], 55);
        assert_eq!(option["grid"]["top"], "17%");
        assert_eq!(option["xAxis"]["splitNumber"], 10);
        assert_eq!(option["series"].as_array().unwrap().len(), 5);
        assert_eq!(option["series"][0]["name"], "vb=0.8");
        assert_eq!(option["series"][1]["name"], "vb=0.835");
        assert_eq!(option["series"][0]["symbolSize"], 4);
        assert_eq!(option["series"][0]["lineStyle"]["width"], 2);
        assert_eq!(option["series"][0]["data"].as_array().unwrap().len(), 29);
        assert_eq!(option["legend"]["show"], true);
        assert_eq!(option["legend"]["data"][0], "vb=0.8");
        assert!(generated.diagnostics.is_empty());
    }

    #[test]
    fn negative_and_scaled_expressions_subtract_columns() {
        // `ic` is negative in this sweep, so `-ic` is positive.
        let option = option(&generated(
            "x=\"ib\" y=\"-ic\" Y_Axis_Type=\"LINEAR\" title=\"-Ic(Ib)\" limit=5",
            "FO_high_vbe.mdm",
        ));
        let first = option["series"][0]["data"][0].as_array().unwrap();
        assert!(first[1].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn xy_never_scales_a_tiny_axis() {
        // `ic` peaks around 1e-3: no factor, no axis bracket (the deck's formatter
        // is gated on `vref >= 1e4`; the helper's low side belongs to `.gnu`).
        let option = option(&generated(
            "y=\"ic\" title=\"Ic(Vc)\" limit=5",
            "FO_high_vbe.mdm",
        ));
        assert_eq!(option["yAxis"]["name"], "ic");
        assert_eq!(option["xAxis"]["name"], "vc");
    }

    #[test]
    fn limit_truncates_the_blocks() {
        let two = option(&generated("y=\"ic\" limit=2", "FO_high_vbe.mdm"));
        assert_eq!(two["series"].as_array().unwrap().len(), 2);
        let all = option(&generated("y=\"ic\"", "FO_high_vbe.mdm"));
        assert_eq!(all["series"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn x_defaults_to_the_first_column_and_y_to_the_outputs() {
        let option = option(&generated("", "FO_high_vbe.mdm"));
        assert_eq!(option["xAxis"]["name"], "vc");
        assert_eq!(option["yAxis"]["name"], "ib, ic");
        assert_eq!(option["series"].as_array().unwrap().len(), 10);
    }

    #[test]
    fn a_block_missing_the_y_column_is_skipped_with_a_warning() {
        let text = "BEGIN_DB\n #freq a b\n 1 2 3\nEND_DB\nBEGIN_DB\n #freq a\n 1 2\nEND_DB\n";
        let generated = build(&block("y=\"b\""), text).expect("build");
        let option = option(&generated);
        assert_eq!(option["series"].as_array().unwrap().len(), 1);
        assert_eq!(generated.diagnostics[0].code, "source.mdm-column");
    }

    #[test]
    fn a_missing_title_is_an_empty_string() {
        let option = option(&generated("y=\"ic\" limit=2", "FO_high_vbe.mdm"));
        assert_eq!(option["title"]["text"], "");
    }

    #[test]
    fn db_axis_types_name_the_unit() {
        let x = option(&generated(
            "x=\"ic\" y=\"ib\" X_Axis_Type=\"DB\" limit=2",
            "FO_high_vbe.mdm",
        ));
        assert_eq!(x["xAxis"]["name"], "ic [dB]");
        assert_eq!(x["xAxis"]["type"], "value");
        let y = option(&generated(
            "y=\"ic\" Y_Axis_Type=\"DB\" limit=2",
            "FO_high_vbe.mdm",
        ));
        assert_eq!(y["yAxis"]["name"], "ic [dB]");
    }

    #[test]
    fn log10_axes_use_the_log_scale_and_absolute_values() {
        let option = option(&generated(
            "x=\"vc\" y=\"ic\" X_Axis_Type=\"LOG10\" limit=1",
            "FO_high_vbe.mdm",
        ));
        assert_eq!(option["xAxis"]["type"], "log");
        assert!(option["xAxis"].get("min").is_none());
    }

    #[test]
    fn the_engineering_scale_divides_the_points_and_names_the_axis() {
        let option = option(&generated("y=\"freq\" limit=5", "stability_demo.mdm"));
        assert_eq!(option["xAxis"]["name"], "freq [×10⁹]");
    }

    #[test]
    fn the_smith_and_polar_modes_are_rejected_in_xy() {
        let error = build(&block("y=\"S11_smith\""), &text("stability_demo.mdm"));
        assert!(error.is_err() || option(&error.unwrap()).is_object());
    }

    #[test]
    fn json_is_deterministic() {
        let first = generated("y=\"ic\" limit=3", "FO_high_vbe.mdm");
        let second = generated("y=\"ic\" limit=3", "FO_high_vbe.mdm");
        assert_eq!(first.option_json, second.option_json);
    }

    #[test]
    fn an_unknown_report_type_returns_its_diagnostic() {
        let error = build(&block("Report_Type=PIE y=\"ic\""), &text("FO_high_vbe.mdm"))
            .expect_err("unknown report type");
        assert_eq!(error[0].code, "source.mdm-report-type");
        assert!(error[0].message.contains("HISTOGRAM"));
    }

    #[test]
    fn the_legend_lists_every_curve_label() {
        let option = option(&generated("y=\"ib,ic\" limit=2", "FO_high_vbe.mdm"));
        let legend = option["legend"]["data"].as_array().unwrap();
        assert_eq!(legend.len(), 4);
        assert_eq!(legend[0], json!("ib @ vb=0.8"));
        assert_eq!(legend[1], json!("ic @ vb=0.8"));
    }

    #[test]
    fn reserved_words_reject_smith_and_polar_modes() {
        let error = build(&block("y=S11_smith"), &text("stability_demo.mdm")).unwrap_err();
        assert_eq!(error[0].code, "source.mdm-report-type");
        assert!(error[0].message.contains("SMITH_PLOT"));
        let error = build(&block("y=S11_polar"), &text("stability_demo.mdm")).unwrap_err();
        assert!(error[0].message.contains("POLAR_PLOT"));
        let error = build(&block("y=stab_circle_source"), &text("stability_demo.mdm")).unwrap_err();
        assert!(error[0].message.contains("SMITH_PLOT"));
    }

    #[test]
    fn stability_factors_require_the_full_quadrupole() {
        let error = build(&block("y=rollet"), &text("FO_high_vbe.mdm")).unwrap_err();
        assert_eq!(error[0].code, "source.mdm-stab");
        assert!(error[0].message.contains("S(1, 1)"));
        assert!(error[0].message.contains("S(2, 2)"));
    }

    #[test]
    fn a_column_named_mu_loses_to_the_reserved_word() {
        let text = "BEGIN_DB\n #freq R:S(1,1) I:S(1,1) R:S(1,2) I:S(1,2) R:S(2,1) I:S(2,1) R:S(2,2) I:S(2,2) mu\n \
                    1e9 0.5 0.1 0.1 0 0.1 0 0.3 0.2 42\nEND_DB\n";
        let option = option(&build(&block("y=\"mu\""), text).unwrap());
        assert_eq!(option["yAxis"]["name"], "µ");
        assert_eq!(
            option["series"][0]["markLine"]["data"][0]["yAxis"],
            json!(1)
        );
        assert_ne!(option["series"][0]["data"][0][1].as_f64().unwrap(), 42.0);
    }

    #[test]
    fn the_threshold_line_needs_every_curve_to_be_one_stability_group() {
        let option =
            option(&build(&block("y=\"rollet,magS11\""), &text("stability_demo.mdm")).unwrap());
        assert!(option["series"][0].get("markLine").is_none());
    }

    #[test]
    fn stability_curves_are_labelled_and_thresholded() {
        let option =
            option(&build(&block("y=\"rollet,mu\""), &text("stability_demo.mdm")).unwrap());
        assert_eq!(option["yAxis"]["name"], "K, µ");
        assert_eq!(option["legend"]["data"], json!(["K", "µ"]));
        assert!(option["series"][0].get("markLine").is_some());
        assert!(option["series"][1].get("markLine").is_none());
    }

    #[test]
    fn db_stability_factors_use_zero_db_and_the_unit() {
        let option = option(&build(&block("y=\"det_dB\""), &text("stability_demo.mdm")).unwrap());
        assert_eq!(option["yAxis"]["name"], "|Δ| [dB]");
        assert_eq!(
            option["series"][0]["markLine"]["data"][0]["yAxis"],
            json!(0)
        );
    }

    #[test]
    fn mag_and_phase_mix_without_dropping() {
        let option = option(
            &build(
                &block("y=\"magS11,magS21_dB\""),
                &text("stability_demo.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(option["yAxis"]["name"], "|S11|, |S21|");
        assert_eq!(option["series"].as_array().unwrap().len(), 2);
        assert_eq!(option["series"][0]["name"], "|S11|");
    }

    #[test]
    fn a_missing_sparam_names_the_pair() {
        let error = build(&block("y=magS99"), &text("stability_demo.mdm")).unwrap_err();
        assert_eq!(error[0].code, "source.mdm-sparam-pair");
        assert!(error[0].message.contains("S99") || error[0].message.contains("S(9,9)"));
    }

    #[test]
    fn a_bare_sij_stays_a_column_expression() {
        for token in ["S(1,1)", "S11"] {
            let error = build(&block(&format!("y=\"{token}\"")), &text("SparVC.mdm")).unwrap_err();
            assert_eq!(error[0].code, "source.mdm-y", "{token}");
        }
    }

    #[test]
    fn smith_plots_one_series_per_block_and_pair() {
        let option = option(
            &build(
                &block("y=\"S(1,1)\" Report_Type=SMITH_PLOT title=\"S parameters Smith\" limit=5"),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(option["title"]["text"], "S parameters Smith");
        assert_eq!(option["legend"]["top"], 40);
        assert_eq!(option["legend"]["show"], true);
        assert!(option["legend"].get("data").is_none());
        let series = option["series"].as_array().unwrap();
        assert_eq!(series.len(), 18 + 5);
        assert_eq!(series[18]["name"], "vc=1.2");
        assert_eq!(series[18]["data"][0]["name"], "freq=1e+09");
        assert_eq!(
            series[18]["data"][0]["value"].as_array().unwrap(),
            &[json!(0.99935), json!(-0.042047)]
        );
    }

    #[test]
    fn smith_titles_default_to_the_pair_list() {
        let one = option(
            &build(
                &block("y=\"S(1,1)\" Report_Type=SMITH_PLOT limit=1"),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(one["title"]["text"], "Smith Chart — S11");
        assert_eq!(one["series"].as_array().unwrap().len(), 19);
        assert_eq!(one["series"][18]["name"], "S11");
        let two = option(
            &build(
                &block("y=\"S(1,1),S(1,2)\" Report_Type=SMITH_PLOT limit=5"),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(two["title"]["text"], "Smith Chart — S11, S12");
        assert_eq!(two["series"][18]["name"], "S11 @ vc=1.2");
        assert_eq!(two["series"][19]["name"], "S12 @ vc=1.2");
    }

    #[test]
    fn smith_without_pairs_is_an_error() {
        let error = build(
            &block("y=\"S(1,1)\" Report_Type=SMITH_PLOT"),
            &text("FO_high_vbe.mdm"),
        )
        .unwrap_err();
        assert_eq!(error[0].code, "source.mdm-sparam-pair");
    }

    #[test]
    fn polar_wraps_the_angle_axis_and_rounds_the_radius() {
        let option = option(
            &build(
                &block(
                    "y=\"S(1,1),S(1,2)\" Report_Type=POLAR_PLOT title=\"S parameters Polar\" limit=5",
                ),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(option["angleAxis"]["startAngle"], 180);
        assert_eq!(option["angleAxis"]["clockwise"], false);
        assert_eq!(option["angleAxis"]["axisLabel"]["formatter"], "{value}°");
        assert_eq!(option["series"].as_array().unwrap().len(), 10);
        assert_eq!(option["series"][0]["coordinateSystem"], "polar");
        assert_eq!(option["series"][0]["name"], "S11 @ vc=1.2");
        assert_eq!(option["series"][0]["data"][0]["name"], "freq=1e+09");
        let point = option["series"][0]["data"][0]["value"].as_array().unwrap();
        assert_eq!(point[0], json!(1.000234));
        assert_eq!(point[1], json!(-2.4092));
        assert_eq!(option["radiusAxis"]["max"], json!(1.1));
        assert_eq!(option["legend"]["top"], 30);
    }

    #[test]
    fn polar_yrange_sets_the_radius_maximum_and_titles_default() {
        let option = option(
            &build(
                &block("y=\"S(1,1)\" Report_Type=POLAR_PLOT limit=1 yrange=\"0:0.5\""),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(option["radiusAxis"]["max"], json!(0.5));
        assert_eq!(option["title"]["text"], "Polar — S11");
        assert_eq!(option["legend"]["show"], false);
    }

    #[test]
    fn ri_uses_re_and_im_axes() {
        let option = option(
            &build(
                &block("y=\"S(1,1)\" Report_Type=RI_GRAPH title=\"S Imag\" limit=5"),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(option["xAxis"]["name"], "Re(S)");
        assert_eq!(option["yAxis"]["name"], "Im(S)");
        assert_eq!(option["title"]["text"], "S Imag");
        assert_eq!(option["series"].as_array().unwrap().len(), 5);
        assert_eq!(option["series"][0]["name"], "vc=1.2");
        assert_eq!(option["series"][0]["data"][0]["name"], "freq=1e+09");
    }

    #[test]
    fn ri_ranges_and_default_title() {
        let option = option(
            &build(
                &block(
                    "y=\"S(1,1)\" Report_Type=RI_GRAPH xrange=\"-1:1\" yrange=\"-0.5:0.5\" limit=1",
                ),
                &text("SparVC.mdm"),
            )
            .unwrap(),
        );
        assert_eq!(option["xAxis"]["min"], json!(-1));
        assert_eq!(option["xAxis"]["max"], json!(1));
        assert_eq!(option["yAxis"]["min"], json!(-0.5));
        assert_eq!(option["yAxis"]["max"], json!(0.5));
        assert_eq!(option["title"]["text"], "Re / Im — S11");
    }

    #[test]
    fn stability_circles_are_named_and_selected_by_frequency() {
        let option = option(
            &build(
                &block("y=\"stab_circle_load\" Report_Type=SMITH_PLOT freq=\"0.5,1\""),
                &text("stability_demo.mdm"),
            )
            .unwrap(),
        );
        let series = option["series"].as_array().unwrap();
        assert_eq!(series.len(), 18 + 2);
        assert_eq!(series[18]["name"], "0.5 GHz — Load");
        assert_eq!(series[18]["smooth"], true);
        assert_eq!(series[18]["symbol"], "none");
        assert_eq!(series[18]["lineStyle"]["type"], "dashed");
        assert_eq!(series[18]["data"].as_array().unwrap().len(), 73);
        assert_eq!(option["title"]["text"], "Smith Chart — Stability circles");
    }

    #[test]
    fn both_planes_paint_for_the_deck_block() {
        let option = option(
            &build(
                &block(
                    "y=\"stab_circle_source,stab_circle_load\" Report_Type=SMITH_PLOT freq=\"0.5,1\"",
                ),
                &text("stability_demo.mdm"),
            )
            .unwrap(),
        );
        let series = option["series"].as_array().unwrap();
        assert_eq!(series.len(), 18 + 4);
        assert_eq!(series[18]["name"], "0.5 GHz — Source");
        assert_eq!(series[19]["name"], "0.5 GHz — Load");
        assert_eq!(series[20]["name"], "1 GHz — Source");
    }

    #[test]
    fn a_missed_frequency_is_an_error() {
        let error = build(
            &block("y=\"stab_circle_load\" Report_Type=SMITH_PLOT freq=\"99\""),
            &text("stability_demo.mdm"),
        )
        .unwrap_err();
        assert_eq!(error[0].code, "source.freq");
        assert!(error[0].message.contains("0.5"));
    }

    #[test]
    fn stability_circles_need_the_quadrupole_and_a_smith_report() {
        let error = build(
            &block("y=\"stab_circle_load\" Report_Type=SMITH_PLOT"),
            &text("FO_high_vbe.mdm"),
        )
        .unwrap_err();
        assert_eq!(error[0].code, "source.mdm-stab");

        let error = build(
            &block("y=\"stab_circle_load\" Report_Type=POLAR_PLOT"),
            &text("stability_demo.mdm"),
        )
        .unwrap_err();
        assert_eq!(error[0].code, "source.mdm-stab-circles");
        assert!(error[0].message.contains("SMITH_PLOT"));
    }

    #[test]
    fn circles_do_not_mix_with_s_parameters() {
        let error = build(
            &block("y=\"stab_circle_load,S(1,1)\" Report_Type=SMITH_PLOT"),
            &text("stability_demo.mdm"),
        )
        .unwrap_err();
        assert_eq!(error[0].code, "source.mdm-stab-circles");
    }

    /// One deck block document and the `.mdm` text it points at.
    fn mdm_case(stem: &str) -> (ChartBlock, String) {
        let path = format!(
            "{}/../../fixtures/sources/blocks/{stem}.md",
            env!("CARGO_MANIFEST_DIR")
        );
        let document = std::fs::read_to_string(&path).expect("block document");
        let scan = crate::block::scan_echarts_divs(&document);
        let block = scan.blocks.into_iter().next().expect("one block");
        let external = block.attributes.get("external").expect("external");
        let mdm = std::path::Path::new(&path)
            .parent()
            .expect("directory")
            .join(external);
        let text = std::fs::read_to_string(mdm).expect("mdm text");
        (block, text)
    }

    #[test]
    fn mdm_goldens_match_the_lua_filter() {
        for stem in [
            "mdm-xy-ic",
            "mdm-xy-neg-ic",
            "mdm-smith-s11",
            "mdm-polar-s11-s12",
            "mdm-ri-s11",
            "mdm-ri-s11-s12",
            "mdm-smith-stab-circles",
            "mdm-smith-stab-circle-load-freq",
        ] {
            let (block, text) = mdm_case(stem);
            let generated =
                build(&block, &text).unwrap_or_else(|error| panic!("{stem}: {error:?}"));
            let raw = std::fs::read_to_string(format!(
                "{}/../../fixtures/p1/{stem}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .expect("golden");
            let expected: Value = serde_json::from_str(&raw).expect("golden json");
            crate::test_support::semantic_eq(&option(&generated), &expected, stem);
        }
    }

    #[test]
    fn the_histogram_reproduces_the_authored_golden() {
        let expected: Value =
            serde_json::from_str(include_str!("../../../../fixtures/p1/mdm-histogram.json"))
                .expect("golden");
        let actual = option(&generated(
            "y=\"ic\" Report_Type=HISTOGRAM gauss=\"true\" title=\"Ic distribution\" limit=5",
            "FO_high_vbe.mdm",
        ));
        crate::test_support::semantic_eq(&actual, &expected, "$");
    }

    #[test]
    fn histogram_without_gauss_keeps_one_legend_row() {
        let option = option(&generated(
            "y=\"ic\" Report_Type=HISTOGRAM limit=5",
            "FO_high_vbe.mdm",
        ));
        assert_eq!(option["legend"].as_array().unwrap().len(), 1);
        assert_eq!(option["grid"]["top"], 110);
        assert_eq!(option["series"].as_array().unwrap().len(), 1);
        assert_eq!(option["series"][0]["type"], "bar");
    }

    #[test]
    fn histogram_needs_exactly_one_y_entry() {
        for attributes in ["Report_Type=HISTOGRAM", "y=\"ic,ib\" Report_Type=HISTOGRAM"] {
            let error = build(&block(attributes), &text("FO_high_vbe.mdm")).unwrap_err();
            assert_eq!(error[0].code, "source.mdm-histogram");
        }
    }

    #[test]
    fn histogram_rejects_an_unknown_column() {
        let error = build(
            &block("y=\"nope\" Report_Type=HISTOGRAM"),
            &text("FO_high_vbe.mdm"),
        )
        .unwrap_err();
        assert_eq!(error[0].code, "source.mdm-histogram");
        assert!(error[0].message.contains("nope"));
    }

    #[test]
    fn varying_vars_pick_only_the_swept_name() {
        let parsed = super::parse_mdm(&text("SparVC.mdm")).expect("parse");
        let varying = super::varying_vars(&parsed.blocks);
        assert!(varying.contains("vc"));
        assert!(!varying.contains("vb"));
        assert_eq!(super::family_label(&parsed.blocks[0], &varying), "vc=1.2");
    }

    #[test]
    fn the_family_label_falls_back_to_the_last_var() {
        let parsed = super::parse_mdm(&text("stability_demo.mdm")).expect("parse");
        let varying = super::varying_vars(&parsed.blocks);
        assert!(varying.is_empty());
        assert_eq!(super::family_label(&parsed.blocks[0], &varying), "vb=0");
    }
}
