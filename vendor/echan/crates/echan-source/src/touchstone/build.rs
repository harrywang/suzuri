// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Option builders: Touchstone data + `modes` attribute → strict ECharts option
//! JSON.
//!
//! Mirrors `snp_build_xy_config`, `snp_build_smith_config`,
//! `snp_build_stab_circles_config`, and `snp_build_polar_config` in
//! `../mars-doc/md2slides/lua/echarts.lua` (l. 1041-1326), field set and
//! palette included. `tooltip` objects are emitted as the Lua does; echan
//! accepts and ignores them in static snapshots.

use echan_model::{Diagnostic, Severity};
use serde_json::{Value, json};

use super::Touchstone;
use super::modes::{Mode, ModeGroup, ModeKind, Plane, resolve_modes};
use super::series::series_points;
use super::stability::{CIRCLE_STEPS, arc_points, circles_from_s_matrix, select_frequencies};
use crate::block::ChartBlock;
use crate::palette::color;
use crate::smith::SmithBase;

pub use crate::generated::Generated;

const LEGEND_TOP_PX: i64 = 40;
const LEGEND_POLAR_TOP_PX: i64 = 30;

/// Builds the option document of one Touchstone block.
///
/// `external` is the block's `external` path as written; only its file stem is
/// used, for the filename fallback of `modes`. An empty mode list, a missed
/// `freq` selection, or an untraceable stability circle is an error.
pub fn build(
    block: &ChartBlock,
    external: &str,
    data: &Touchstone,
) -> Result<Generated, Vec<Diagnostic>> {
    let (modes, group, mut diagnostics) = resolve_modes(
        block.attributes.get("modes"),
        file_stem(external),
        data.ports,
    );
    if modes.is_empty() {
        return Err(diagnostics);
    }

    let value = match group {
        ModeGroup::Smith => build_smith(&modes, data),
        ModeGroup::Polar => build_polar(&modes, data),
        ModeGroup::StabCircles => {
            match build_stability_circles(&modes, data, block.attributes.get("freq")) {
                Ok(value) => value,
                Err(errors) => {
                    diagnostics.extend(errors);
                    return Err(diagnostics);
                }
            }
        }
        _ => build_xy(&modes, group, data),
    };

    let option_json = serde_json::to_string(&value).map_err(|error| {
        vec![Diagnostic::new(
            "source.touchstone-json",
            Severity::Error,
            "touchstone",
            format!("cannot serialize the option document: {error}"),
        )]
    })?;
    Ok(Generated {
        option_json,
        diagnostics,
    })
}

fn build_xy(modes: &[Mode], group: ModeGroup, data: &Touchstone) -> Value {
    let labels: Vec<String> = modes.iter().map(Mode::label).collect();
    let unit = match group {
        ModeGroup::Db | ModeGroup::StabDb => " [dB]",
        ModeGroup::Ang => " [deg]",
        _ => "",
    };
    let y_name = format!("{}{unit}", labels.join(" "));

    let is_stab = matches!(group, ModeGroup::Stab | ModeGroup::StabDb);
    let mut params: Vec<String> = Vec::with_capacity(modes.len());
    for mode in modes {
        let param = if is_stab {
            mode.label()
        } else {
            let (i, j) = mode.ports.unwrap_or((0, 0));
            format!("S{i}{j}")
        };
        if !params.contains(&param) {
            params.push(param);
        }
    }
    let title = format!("{} {} vs frequency", group_word(group), params.join(", "));

    let mut series = Vec::with_capacity(modes.len());
    for (index, mode) in modes.iter().enumerate() {
        let mut line = json!({
            "name": mode.label(),
            "data": series_points(&data.rows, mode, &data.header),
            "type": "line",
            "smooth": false,
            "symbol": "circle",
            "symbolSize": 4,
            "itemStyle": {"color": color(index)},
        });
        if is_stab && index == 0 {
            let (threshold, label) = if group == ModeGroup::StabDb {
                (0, "stability threshold = 0 dB")
            } else {
                (1, "stability threshold = 1")
            };
            line["markLine"] = json!({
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
            });
        }
        series.push(line);
    }

    json!({
        "title": {
            "text": title,
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "backgroundColor": "transparent",
        "legend": {
            "show": modes.len() > 1,
            "top": LEGEND_TOP_PX,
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
        "xAxis": {
            "type": "value",
            "name": "Frequency [GHz]",
            "nameLocation": "middle",
            "nameGap": 35,
            "splitNumber": 10,
            "axisLabel": {"color": "#fff", "hideOverlap": true},
            "minorTick": {"show": true, "splitNumber": 5},
            "splitLine": {"lineStyle": {"color": "#333"}},
            "nameTextStyle": {"color": "#fff", "fontSize": 16},
        },
        "yAxis": {
            "type": "value",
            "name": y_name,
            "nameLocation": "middle",
            "nameGap": 50,
            "axisLabel": {"color": "#fff"},
            "splitLine": {"lineStyle": {"color": "#333"}},
            "nameTextStyle": {"color": "#fff", "fontSize": 16},
        },
        "series": series,
    })
}

fn build_smith(modes: &[Mode], data: &Touchstone) -> Value {
    let params: Vec<String> = modes
        .iter()
        .map(|mode| {
            let (i, j) = mode.ports.unwrap_or((0, 0));
            format!("S{i}{j}")
        })
        .collect();
    let mut option = SmithBase::new().with_title(&format!("Smith Chart — {}", params.join(", ")));
    option["legend"] = legend(modes.len() > 1, LEGEND_TOP_PX);
    push_data_series(&mut option, modes, data, 5, true);
    option
}

fn build_polar(modes: &[Mode], data: &Touchstone) -> Value {
    let params: Vec<String> = modes
        .iter()
        .map(|mode| {
            let (i, j) = mode.ports.unwrap_or((0, 0));
            format!("S{i}{j}")
        })
        .collect();
    let labels: Vec<String> = modes.iter().map(Mode::label).collect();

    let mut series = Vec::with_capacity(modes.len());
    let mut r_max = 0.0_f64;
    for (index, mode) in modes.iter().enumerate() {
        let points = series_points(&data.rows, mode, &data.header);
        for point in &points {
            if let Some(radius) = point["value"][0].as_f64()
                && radius > r_max
            {
                r_max = radius;
            }
        }
        series.push(json!({
            "name": mode.label(),
            "type": "line",
            "coordinateSystem": "polar",
            "symbol": "circle",
            "symbolSize": 4,
            "smooth": false,
            "lineStyle": {"color": color(index), "width": 2},
            "itemStyle": {"color": color(index)},
            "data": points,
        }));
    }

    let radius_max = if r_max > 0.0 {
        (r_max * 10.0).ceil() / 10.0
    } else {
        1.0
    };

    json!({
        "backgroundColor": "transparent",
        "title": {
            "text": format!("Polar — {}", params.join(", ")),
            "top": 4,
            "left": "center",
            "textStyle": {"color": "#e8c547", "fontSize": 16},
        },
        "legend": {
            "show": modes.len() > 1,
            "data": labels,
            "top": LEGEND_POLAR_TOP_PX,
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
    })
}

fn build_stability_circles(
    modes: &[Mode],
    data: &Touchstone,
    frequency: Option<&str>,
) -> Result<Value, Vec<Diagnostic>> {
    let mut circles = Vec::new();
    let mut freqs_ghz = Vec::new();
    for row in &data.rows {
        let Some(row_circles) =
            super::series::two_port_matrix(row, &data.header).and_then(circles_from_s_matrix)
        else {
            continue;
        };
        let freq_ghz = row.freq_hz / 1e9;
        if !freq_ghz.is_finite() {
            continue;
        }
        freqs_ghz.push(freq_ghz);
        circles.push((freq_ghz, row_circles));
    }

    let selection = select_frequencies(frequency, &freqs_ghz).map_err(|message| {
        vec![Diagnostic::new(
            "source.freq",
            Severity::Error,
            "touchstone",
            message,
        )]
    })?;

    let planes: Vec<Plane> = modes
        .iter()
        .filter_map(|mode| match mode.kind {
            ModeKind::StabCircle(plane) => Some(plane),
            _ => None,
        })
        .collect();

    let mut series = Vec::new();
    let mut color_index = 0;
    let mut degenerate = 0;
    for index in selection {
        let (freq_ghz, row_circles) = circles[index];
        for plane in &planes {
            let circle = match plane {
                Plane::Source => row_circles.source,
                Plane::Load => row_circles.load,
            };
            let Some((re, im, radius)) = circle else {
                degenerate += 1;
                continue;
            };
            let Some(points) = arc_points((re, im), radius, CIRCLE_STEPS) else {
                continue;
            };
            let plane_label = match plane {
                Plane::Source => "Source",
                Plane::Load => "Load",
            };
            let data_points: Vec<Value> = points
                .iter()
                .map(|(x, y)| json!([super::series::round(*x, 6), super::series::round(*y, 6)]))
                .collect();
            series.push(json!({
                "name": format!(
                    "{} GHz — {plane_label}",
                    super::series::format_g(freq_ghz, 4)
                ),
                "type": "line",
                "smooth": true,
                "symbol": "none",
                "lineStyle": {
                    "color": color(color_index),
                    "width": 2,
                    "type": "dashed",
                },
                "itemStyle": {"color": color(color_index)},
                "data": data_points,
            }));
            color_index += 1;
        }
    }

    if series.is_empty() {
        let message = if degenerate > 0 {
            "no stability circle can be drawn: every circle is degenerate \
             (|S12·S21| ≈ 0 unilateral, or |Sii|² = |Δ|² infinite radius)"
        } else {
            "no stability circle can be drawn: every circle lies outside the \
             1.05 margin disk — the device is unconditionally stable at the \
             selected frequencies"
        };
        return Err(vec![Diagnostic::new(
            "source.stab-circles",
            Severity::Error,
            "touchstone",
            message,
        )]);
    }

    let mut option = SmithBase::new().with_title("Smith Chart — Stability circles");
    option["legend"] = legend(series.len() > 1, LEGEND_TOP_PX);
    if let Some(array) = option.get_mut("series").and_then(Value::as_array_mut) {
        array.extend(series);
    }
    Ok(option)
}

/// Appends one line series per mode to a Smith template.
fn push_data_series(
    option: &mut Value,
    modes: &[Mode],
    data: &Touchstone,
    symbol_size: u32,
    with_line_style: bool,
) {
    let Some(array) = option.get_mut("series").and_then(Value::as_array_mut) else {
        return;
    };
    for (index, mode) in modes.iter().enumerate() {
        let mut line = json!({
            "name": mode.label(),
            "type": "line",
            "smooth": false,
            "symbol": "circle",
            "symbolSize": symbol_size,
            "itemStyle": {"color": color(index)},
            "data": series_points(&data.rows, mode, &data.header),
        });
        if with_line_style {
            line["lineStyle"] = json!({"color": color(index), "width": 2});
        }
        array.push(line);
    }
}

fn legend(show: bool, top: i64) -> Value {
    json!({
        "show": show,
        "top": top,
        "left": "center",
        "orient": "horizontal",
        "textStyle": {"color": "#fff"},
    })
}

fn group_word(group: ModeGroup) -> &'static str {
    match group {
        ModeGroup::Mag | ModeGroup::Db => "Magnitude",
        ModeGroup::Ang => "Phase",
        ModeGroup::Re => "Real part",
        ModeGroup::Im => "Imag. part",
        ModeGroup::Stab | ModeGroup::StabDb => "Stability factors",
        other => other.as_str(),
    }
}

/// Basename without its extension, as the Lua filter derives it.
fn file_stem(external: &str) -> &str {
    let name = external.rsplit(['/', '\\']).next().unwrap_or(external);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Generated, build};
    use crate::attributes::Attributes;
    use crate::block::{BlockSpec, ChartBlock};
    use crate::touchstone::header::Header;
    use crate::touchstone::{Row, Touchstone, parse_touchstone};

    fn block(attributes: &str) -> ChartBlock {
        ChartBlock {
            range: 0..0,
            content_range: 0..0,
            line: 1,
            spec: BlockSpec::default(),
            attributes: Attributes::parse(attributes).expect("attributes"),
        }
    }

    fn fixture(file: &str) -> Touchstone {
        let path = format!(
            "{}/../../fixtures/sources/sparams/{file}",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).expect("fixture");
        let ports = crate::touchstone::snp_ports(std::path::Path::new(file)).expect("ports");
        parse_touchstone(&text, ports).expect("touchstone")
    }

    fn generated(attributes: &str, file: &str) -> Generated {
        build(
            &block(attributes),
            &format!("./sparams/{file}"),
            &fixture(file),
        )
        .expect("build")
    }

    fn option(generated: &Generated) -> Value {
        serde_json::from_str(&generated.option_json).expect("option json")
    }

    #[test]
    fn xy_db_uses_the_lua_field_set() {
        let generated = generated("modes=\"magS11_dB,magS22_dB\"", "sparams_magS21_dB.s2p");
        let option = option(&generated);
        assert_eq!(option["title"]["text"], "Magnitude S11, S22 vs frequency");
        assert_eq!(option["title"]["textStyle"]["fontSize"], 16);
        assert_eq!(option["backgroundColor"], "transparent");
        assert_eq!(option["legend"]["show"], true);
        assert_eq!(option["legend"]["top"], 40);
        assert_eq!(option["grid"]["top"], "17%");
        assert_eq!(option["grid"]["left"], "10%");
        assert_eq!(option["xAxis"]["name"], "Frequency [GHz]");
        assert_eq!(option["xAxis"]["axisLabel"]["hideOverlap"], true);
        assert_eq!(option["xAxis"]["splitNumber"], 10);
        assert_eq!(option["yAxis"]["name"], "|S11| |S22| [dB]");
        assert_eq!(option["yAxis"]["nameGap"], 50);

        let series = option["series"].as_array().expect("series");
        assert_eq!(series.len(), 2);
        assert_eq!(series[0]["name"], "|S11|");
        assert_eq!(series[0]["type"], "line");
        assert_eq!(series[0]["symbol"], "circle");
        assert_eq!(series[0]["symbolSize"], 4);
        assert_eq!(series[0]["itemStyle"]["color"], "#e8c547");
        assert_eq!(series[1]["itemStyle"]["color"], "#5b9bd5");
        assert!(series[0].get("markLine").is_none());
        assert!(series[0].get("lineStyle").is_none());
        assert!(
            !option["series"][0]["data"]
                .as_array()
                .expect("data")
                .is_empty()
        );
    }

    #[test]
    fn defaults_apply_when_modes_is_absent() {
        // A neutral stem: a `_magS21_dB` suffix would select the filename
        // fallback instead of the s2p defaults.
        let generated = build(
            &block(""),
            "./measurements/amp.s2p",
            &fixture("sparams_magS21_dB.s2p"),
        )
        .expect("build");
        let option = option(&generated);
        assert_eq!(option["title"]["text"], "Magnitude S21, S11 vs frequency");
        assert_eq!(option["legend"]["show"], true);
    }

    #[test]
    fn single_series_hides_the_legend() {
        let generated = generated("modes=S11_smith", "sparams_magS21_dB.s2p");
        let option = option(&generated);
        assert_eq!(option["legend"]["show"], false);
        assert_eq!(option["title"]["text"], "Smith Chart — S11");
        assert!(option["grid"].get("axisAspectRatio").is_none());

        let series = option["series"].as_array().expect("series");
        assert_eq!(series.len(), 19);
        let data_series = series.last().expect("data series");
        assert_eq!(data_series["name"], "S11");
        assert_eq!(data_series["type"], "line");
        assert_eq!(data_series["symbolSize"], 5);
        assert_eq!(data_series["lineStyle"]["color"], "#e8c547");
        assert_eq!(data_series["itemStyle"]["color"], "#e8c547");
        assert_eq!(data_series["smooth"], false);
    }

    #[test]
    fn polar_carries_the_angle_axis_and_radius_max() {
        let generated = generated("modes=\"S11_polar,S12_polar\"", "sparams_magS21_dB.s2p");
        let option = option(&generated);
        assert_eq!(option["title"]["text"], "Polar — S11, S12");
        assert_eq!(option["legend"]["show"], true);
        assert_eq!(option["legend"]["data"], json!(["S11", "S12"]));
        assert_eq!(option["polar"]["center"], json!(["50%", "55%"]));
        assert_eq!(option["polar"]["radius"], "75%");
        assert_eq!(option["angleAxis"]["startAngle"], 180);
        assert_eq!(option["angleAxis"]["clockwise"], false);
        assert_eq!(option["angleAxis"]["min"], -180);
        assert_eq!(option["angleAxis"]["max"], 180);
        assert_eq!(option["angleAxis"]["interval"], 30);
        assert_eq!(option["angleAxis"]["axisLabel"]["formatter"], "{value}°");
        assert_eq!(option["radiusAxis"]["name"], "|S|");
        assert_eq!(option["radiusAxis"]["min"], 0);
        assert!(option["radiusAxis"]["max"].as_f64().expect("max") > 0.0);
        assert_eq!(option["series"][0]["coordinateSystem"], "polar");
        assert_eq!(option["series"][0]["lineStyle"]["color"], "#e8c547");
    }

    #[test]
    fn polar_radius_max_rounds_up_to_one_decimal() {
        let data = synthetic_one_port(0.55);
        let generated = build(&block("modes=S11_polar"), "./amp.s1p", &data).expect("build");
        let option = option(&generated);
        assert_eq!(option["radiusAxis"]["max"], json!(0.6));
    }

    #[test]
    fn stability_factors_get_the_threshold_mark_line() {
        let generated = generated("modes=rollett", "stability_demo_MA.s2p");
        let option = option(&generated);
        assert_eq!(option["title"]["text"], "Stability factors K vs frequency");
        assert_eq!(option["yAxis"]["name"], "K");
        assert_eq!(option["legend"]["show"], false);
        let series = &option["series"][0];
        assert_eq!(series["name"], "K");
        assert_eq!(series["markLine"]["silent"], true);
        assert_eq!(series["markLine"]["data"][0]["yAxis"], json!(1));
        assert_eq!(
            series["markLine"]["label"]["formatter"],
            "stability threshold = 1"
        );
    }

    #[test]
    fn db_stability_factors_threshold_at_zero() {
        let generated = generated("modes=\"det_dB,mu_dB\"", "stability_demo_MA.s2p");
        let option = option(&generated);
        assert_eq!(
            option["title"]["text"],
            "Stability factors |Δ|, µ vs frequency"
        );
        assert_eq!(option["yAxis"]["name"], "|Δ| µ [dB]");
        let series = &option["series"][0];
        assert_eq!(series["markLine"]["data"][0]["yAxis"], json!(0));
        assert_eq!(
            series["markLine"]["label"]["formatter"],
            "stability threshold = 0 dB"
        );
    }

    #[test]
    fn stability_circles_select_the_requested_frequencies() {
        let generated = generated(
            "modes=stab_circle_load freq=\"0.5,1,1.5,2\"",
            "stability_demo_MA.s2p",
        );
        let option = option(&generated);
        assert_eq!(option["title"]["text"], "Smith Chart — Stability circles");
        let series = option["series"].as_array().expect("series");
        // 18 template series (17 grid lines + 1 label scatter) + 4 circles.
        assert_eq!(series.len(), 18 + 4);
        let names: Vec<&str> = series[18..]
            .iter()
            .map(|line| line["name"].as_str().expect("name"))
            .collect();
        assert_eq!(
            names,
            [
                "0.5 GHz — Load",
                "1 GHz — Load",
                "1.5 GHz — Load",
                "2 GHz — Load"
            ]
        );
        assert_eq!(series[18]["lineStyle"]["type"], "dashed");
        assert_eq!(series[18]["lineStyle"]["color"], "#e8c547");
        assert_eq!(series[18]["symbol"], "none");
        assert_eq!(series[18]["smooth"], true);
        for line in &series[18..] {
            let points = line["data"].as_array().expect("points");
            assert!(!points.is_empty());
            for point in points {
                let re = point[0].as_f64().expect("re");
                let im = point[1].as_f64().expect("im");
                assert!(re.hypot(im) <= 1.05 + 1e-6);
            }
        }
    }

    #[test]
    fn stability_circles_without_freq_plot_every_visible_circle() {
        let generated = generated("modes=stab_circle_load", "stability_demo_MA.s2p");
        let option = option(&generated);
        let series = option["series"].as_array().expect("series");
        assert!(series.len() > 18);
        assert!(
            series[18..]
                .iter()
                .all(|line| line["name"].as_str().expect("name").ends_with("— Load"))
        );
    }

    #[test]
    fn a_missed_frequency_is_an_error() {
        let error = build(
            &block("modes=stab_circle_load freq=99"),
            "./stability_demo_MA.s2p",
            &fixture("stability_demo_MA.s2p"),
        )
        .expect_err("freq");
        let diagnostic = error
            .iter()
            .find(|diagnostic| diagnostic.code == "source.freq")
            .expect("freq diagnostic");
        assert!(diagnostic.message.contains("0.5"));
    }

    #[test]
    fn an_unknown_mode_is_an_error_when_nothing_remains() {
        let error = build(
            &block("modes=bogus"),
            "./sparams_magS21_dB.s2p",
            &fixture("sparams_magS21_dB.s2p"),
        )
        .expect_err("modes");
        assert!(
            error
                .iter()
                .any(|diagnostic| diagnostic.code == "source.modes")
        );
    }

    #[test]
    fn a_dropped_mode_keeps_the_chart_and_warns() {
        let generated = generated("modes=\"mu,magS11\"", "stability_demo_MA.s2p");
        assert!(
            generated
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "source.mode-group")
        );
        let option = option(&generated);
        assert_eq!(option["series"].as_array().expect("series").len(), 1);
    }

    #[test]
    fn no_javascript_function_is_emitted() {
        for (attributes, file) in [
            ("modes=S11_smith", "sparams_magS21_dB.s2p"),
            ("modes=\"magS11_dB,magS22_dB\"", "sparams_magS21_dB.s2p"),
            ("modes=\"S11_polar,S12_polar\"", "sparams_magS21_dB.s2p"),
            ("modes=rollett", "stability_demo_MA.s2p"),
            ("modes=\"det_dB,mu_dB\"", "stability_demo_MA.s2p"),
            ("modes=stab_circle_load", "stability_demo_MA.s2p"),
        ] {
            let generated = generated(attributes, file);
            assert!(
                !generated.option_json.contains("function"),
                "{attributes} emitted a function"
            );
        }
    }

    fn synthetic_one_port(magnitude: f64) -> Touchstone {
        Touchstone {
            ports: 1,
            header: Header::default(),
            rows: vec![Row {
                freq_hz: 1e9,
                pairs: vec![magnitude, 90.0],
            }],
            diagnostics: Vec::new(),
        }
    }

    // ------------------------------------------------------------------
    // Golden documents, captured from the Lua filter in task B7.
    // ------------------------------------------------------------------

    #[test]
    fn matches_the_captured_smith_document() {
        assert_golden("modes=S11_smith", "sparams_magS21_dB.s2p", "snp-smith.json");
    }

    #[test]
    fn matches_the_captured_xy_db_document() {
        assert_golden(
            "modes=\"magS11_dB,magS22_dB\"",
            "sparams_magS21_dB.s2p",
            "snp-xy-db.json",
        );
    }

    #[test]
    fn matches_the_captured_polar_document() {
        assert_golden(
            "modes=\"S11_polar,S12_polar\"",
            "sparams_magS21_dB.s2p",
            "snp-polar.json",
        );
    }

    #[test]
    fn matches_the_captured_stability_rollet_document() {
        assert_golden(
            "modes=rollett",
            "stability_demo_MA.s2p",
            "snp-stab-rollet.json",
        );
    }

    #[test]
    fn matches_the_captured_stability_db_document() {
        assert_golden(
            "modes=\"det_dB,mu_dB\"",
            "stability_demo_MA.s2p",
            "snp-stab-db.json",
        );
    }

    #[test]
    fn matches_the_captured_stability_circles_document() {
        assert_golden(
            "modes=stab_circle_load freq=\"0.5,1,1.5,2\"",
            "stability_demo_MA.s2p",
            "snp-stab-circles.json",
        );
    }

    fn assert_golden(attributes: &str, file: &str, golden: &str) {
        let path = format!("{}/../../fixtures/p1/{golden}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("missing golden {path}: {error}"));
        let expected: Value = serde_json::from_str(&text).expect("golden json");
        let actual = option(&generated(attributes, file));
        crate::test_support::semantic_eq(&actual, &expected, "");
    }
}
