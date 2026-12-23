// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Static normalized histogram: Scott binning, Gaussian overlay and the σ
//! annotations, without the Lua filter's JavaScript `custom`/`graphic` layers.
//!
//! Mirrors `build_histogram_json` (`echarts.lua:1662-1930`), the histogram arm
//! of `mdm_build_histogram_config` (`3996-4035`) and the `_hupd` graphic block
//! (`echarts.lua:4345-4395`). The two JS-only layers become a `bar` series and
//! two-point `line`/`scatter` series; the numeric content (bins, densities,
//! zones, Gaussian curve, population points, σ positions) is the Lua's.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// One occupied bin: its centre and normalized density.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bin {
    pub center: f64,
    pub density: f64,
}

/// The population statistics and the bins they produce.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub n: usize,
    pub mean: f64,
    pub stddev: f64,
    pub bwidth: f64,
    pub bins: Vec<Bin>,
    /// Gaussian PDF at the mean (`ymax_gauss` in the Lua).
    pub gauss_peak: f64,
    /// `max(gauss_peak, max density) * 1.18` — the with-Gaussian y maximum.
    pub axis_max: f64,
}

/// Gaussian PDF; zero for a degenerate (zero-variance) population.
pub fn gauss_pdf(x: f64, mean: f64, stddev: f64) -> f64 {
    if stddev == 0.0 {
        return 0.0;
    }
    let sqrt2pi = (2.0 * std::f64::consts::PI).sqrt();
    (1.0 / (stddev * sqrt2pi)) * (-((x - mean).powi(2)) / (2.0 * stddev * stddev)).exp()
}

/// Population statistics with Scott's width rebased to an odd, mean-centred
/// bar count (`echarts.lua:1673-1718`).
///
/// `None` when there are fewer than two values; the caller of [`build`] must
/// guarantee at least two.
pub fn statistics(values: &[f64]) -> Option<Stats> {
    let n = values.len();
    if n < 2 {
        return None;
    }

    let mut sum1 = 0.0_f64;
    let mut sum2 = 0.0_f64;
    let mut low = values[0];
    let mut high = values[0];
    for &value in values {
        sum1 += value;
        sum2 += value * value;
        low = low.min(value);
        high = high.max(value);
    }
    let mean = sum1 / n as f64;
    let variance = (sum2 / n as f64 - mean * mean).max(0.0);
    let stddev = variance.sqrt();

    // Scott's rule.
    let mut bwidth = if stddev > 0.0 {
        (3.49 * stddev) / (n as f64).powf(1.0 / 3.0)
    } else {
        1.0
    };
    if bwidth == 0.0 {
        bwidth = 1.0;
    }

    // Odd bar count centred on the mean.
    let max_offset = (mean - low).max(high - mean);
    if max_offset > 0.0 {
        let k = ((max_offset / bwidth) - 0.5).ceil().max(1.0);
        bwidth = (max_offset + 0.00000001) / (k + 0.5);
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for &value in values {
        let center = bwidth * ((value - mean + bwidth / 2.0) / bwidth).floor() + mean;
        let key = format!("{center:.8}");
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut bins: Vec<Bin> = counts
        .into_iter()
        .map(|(key, count)| {
            let center = key.parse::<f64>().unwrap_or_default();
            Bin {
                center,
                density: count as f64 / (n as f64 * bwidth),
            }
        })
        .collect();
    bins.sort_by(|left, right| left.center.total_cmp(&right.center));

    let gauss_peak = gauss_pdf(mean, mean, stddev);
    let max_density = bins.iter().map(|bin| bin.density).fold(0.0_f64, f64::max);
    Some(Stats {
        n,
        mean,
        stddev,
        bwidth,
        bins,
        gauss_peak,
        axis_max: max_density.max(gauss_peak) * 1.18,
    })
}

/// Axis, title and legend labels for one histogram.
pub struct HistogramLabels<'a> {
    pub x_label: &'a str,
    pub y_label: &'a str,
    pub title: Option<&'a str>,
    pub histogram_title: &'a str,
    pub gauss_title: &'a str,
    pub gauss: bool,
}

impl<'a> HistogramLabels<'a> {
    /// The `.mdm` block's labels: the x column or expression, the optional
    /// block title, and whether the Gaussian overlay is drawn.
    pub fn mdm(x_label: &'a str, title: Option<&'a str>, gauss: bool) -> Self {
        Self {
            x_label,
            y_label: "Probability Density",
            title,
            histogram_title: "Normalized Histogram",
            gauss_title: "Population Points",
            gauss,
        }
    }
}

/// Builds the option document of one histogram.
///
/// The caller guarantees `values.len() >= 2`; `labels.title` is the block's
/// `title=` (an empty string falls back to the Lua's computed title).
pub fn build(values: &[f64], labels: &HistogramLabels<'_>) -> Value {
    let stats = statistics(values).expect("at least two values");
    let mean = stats.mean;
    let stddev = stats.stddev;
    let xmin = mean - 4.0 * stddev;
    let xmax = mean + 4.0 * stddev;
    let x_label = if labels.x_label.is_empty() {
        "Values"
    } else {
        labels.x_label
    };
    let ylabel = if labels.y_label.is_empty() {
        "Probability Density"
    } else {
        labels.y_label
    };
    let hist_title = if labels.histogram_title.is_empty() {
        "Normalized Histogram"
    } else {
        labels.histogram_title
    };
    let gauss_title = if labels.gauss_title.is_empty() {
        "Population Points"
    } else {
        labels.gauss_title
    };
    let gauss = labels.gauss;

    let chart_title = match labels.title {
        Some(title) if !title.is_empty() => title.to_string(),
        _ => format!(
            "Distribution  N={}  Mean={:.3}  StdDev={:.3}",
            stats.n, mean, stddev
        ),
    };
    let subtext = format!(
        "N={}   Mean={:.3}   StdDev={:.3}   Bin Width={:.3}",
        stats.n, mean, stddev, stats.bwidth
    );

    let mut series = vec![json!({
        "name": hist_title,
        "type": "bar",
        "barWidth": "100%",
        "barCategoryGap": "0%",
        "barGap": "0%",
        "itemStyle": {
            "color": "#19552D",
            "borderColor": "#1a1a2e",
            "borderWidth": 1,
            "opacity": 0.85,
        },
        "data": stats
            .bins
            .iter()
            .map(|bin| json!([fixed(bin.center, 8), fixed(bin.density, 8)]))
            .collect::<Vec<Value>>(),
        "z": 1,
    })];

    let legend = if gauss {
        let zones = [
            (
                sample_zone(mean - 3.0 * stddev, mean - 2.0 * stddev, mean, stddev),
                "#48cae4",
                0.55,
            ),
            (
                sample_zone(mean + 2.0 * stddev, mean + 3.0 * stddev, mean, stddev),
                "#48cae4",
                0.55,
            ),
            (
                sample_zone(mean - 2.0 * stddev, mean - stddev, mean, stddev),
                "#0077b6",
                0.60,
            ),
            (
                sample_zone(mean + stddev, mean + 2.0 * stddev, mean, stddev),
                "#0077b6",
                0.60,
            ),
            (
                sample_zone(mean - stddev, mean + stddev, mean, stddev),
                "#00509e",
                0.70,
            ),
        ];
        let names = [
            Some("Outer Zone (99.7%)"),
            None,
            Some("Interm. Zone (95.4%)"),
            None,
            Some("Central Zone (68.2%)"),
        ];
        for ((data, color, opacity), name) in zones.into_iter().zip(names) {
            let mut line = json!({
                "type": "line",
                "data": data,
                "showSymbol": false,
                "connectNulls": false,
                "lineStyle": {"width": 0, "color": "transparent"},
                "areaStyle": {"color": color, "opacity": opacity},
                "emphasis": {"disabled": true},
                "z": 2,
            });
            if let Some(name) = name {
                line["name"] = json!(name);
            }
            series.push(line);
        }

        series.push(json!({
            "type": "line",
            "data": gaussian_line(xmin, xmax, mean, stddev),
            "showSymbol": false,
            "lineStyle": {"color": "#e0e0ff", "width": 1.5},
            "z": 5,
        }));

        let population: Vec<Value> = values
            .iter()
            .filter(|value| **value >= xmin && **value <= xmax)
            .map(|value| json!([fixed(*value, 6), fixed(gauss_pdf(*value, mean, stddev), 8)]))
            .collect();
        if !population.is_empty() {
            series.push(json!({
                "name": gauss_title,
                "type": "scatter",
                "data": population,
                "symbolSize": 6,
                "itemStyle": {"color": "#ff9f43"},
                "z": 6,
            }));
        }

        // Seven vertical σ lines, from the axis to the Gaussian curve.
        for x in [
            mean,
            mean - stddev,
            mean + stddev,
            mean - 2.0 * stddev,
            mean + 2.0 * stddev,
            mean - 3.0 * stddev,
            mean + 3.0 * stddev,
        ] {
            series.push(json!({
                "type": "line",
                "silent": true,
                "symbol": "none",
                "z": 10,
                "lineStyle": {"color": "rgba(255,255,255,0.55)", "width": 1.2},
                "data": [
                    [fixed(x, 8), json!(0)],
                    [fixed(x, 8), fixed(gauss_pdf(x, mean, stddev), 8)],
                ],
            }));
        }

        let sigma = [
            ("μ", mean),
            ("-1σ", mean - stddev),
            ("+1σ", mean + stddev),
            ("-2σ", mean - 2.0 * stddev),
            ("+2σ", mean + 2.0 * stddev),
            ("-3σ", mean - 3.0 * stddev),
            ("+3σ", mean + 3.0 * stddev),
        ];
        series.push(json!({
            "type": "scatter",
            "symbolSize": 0,
            "z": 8,
            "label": {
                "show": true,
                "formatter": "{b}",
                "position": "bottom",
                "distance": 7,
                "color": "#c8c8e8",
                "fontSize": 11,
            },
            "data": sigma
                .into_iter()
                .map(|(name, x)| json!({"name": name, "value": [fixed(x, 8), json!(0)]}))
                .collect::<Vec<Value>>(),
        }));

        // Percentages: 34.1% / 13.6% at 10 px, the outer 2.1% pair at 9 px.
        let percentages = [
            ("34.1%", mean - 0.5 * stddev, 0.42, 10),
            ("34.1%", mean + 0.5 * stddev, 0.42, 10),
            ("13.6%", mean - 1.5 * stddev, 0.14, 10),
            ("13.6%", mean + 1.5 * stddev, 0.14, 10),
            ("2.1%", mean - 2.5 * stddev, 0.04, 9),
            ("2.1%", mean + 2.5 * stddev, 0.04, 9),
        ];
        for size in [10, 9] {
            let points: Vec<Value> = percentages
                .iter()
                .filter(|(_, _, _, point_size)| *point_size == size)
                .map(|(name, x, ratio, _)| {
                    json!({
                        "name": name,
                        "value": [fixed(*x, 8), fixed(stats.gauss_peak * ratio, 8)],
                    })
                })
                .collect();
            series.push(json!({
                "type": "scatter",
                "symbolSize": 0,
                "z": 9,
                "label": {
                    "show": true,
                    "formatter": "{b}",
                    "position": "inside",
                    "color": "#fff",
                    "fontWeight": "bold",
                    "fontSize": size,
                },
                "data": points,
            }));
        }

        vec![
            json!({
                "top": 62,
                "borderWidth": 1,
                "borderColor": "#5555aa",
                "padding": [4, 10],
                "backgroundColor": "rgba(26,26,46,0.8)",
                "textStyle": {"color": "#c8c8e8", "fontSize": 11},
                "data": [
                    {
                        "name": hist_title,
                        "icon": "rect",
                        "itemStyle": {"color": "#19552D", "borderWidth": 1},
                    },
                    {
                        "name": gauss_title,
                        "icon": "circle",
                        "itemStyle": {"color": "#ff9f43"},
                    },
                ],
            }),
            json!({
                "top": 90,
                "borderWidth": 1,
                "borderColor": "#5555aa",
                "padding": [4, 10],
                "backgroundColor": "rgba(26,26,46,0.8)",
                "textStyle": {"color": "#c8c8e8", "fontSize": 11},
                "data": [
                    {
                        "name": "Outer Zone (99.7%)",
                        "icon": "rect",
                        "itemStyle": {"color": "#48cae4"},
                    },
                    {
                        "name": "Interm. Zone (95.4%)",
                        "icon": "rect",
                        "itemStyle": {"color": "#0077b6"},
                    },
                    {
                        "name": "Central Zone (68.2%)",
                        "icon": "rect",
                        "itemStyle": {"color": "#00509e"},
                    },
                ],
            }),
        ]
    } else {
        vec![json!({
            "top": 68,
            "borderWidth": 1,
            "borderColor": "#5555aa",
            "padding": [5, 10],
            "backgroundColor": "rgba(26,26,46,0.8)",
            "textStyle": {"color": "#c8c8e8", "fontSize": 11},
            "data": [{
                "name": hist_title,
                "icon": "rect",
                "itemStyle": {"color": "#19552D", "borderWidth": 1},
            }],
        })]
    };

    let y_max = if gauss {
        stats.axis_max
    } else {
        stats
            .bins
            .iter()
            .map(|bin| bin.density)
            .fold(0.0_f64, f64::max)
            * 1.18
    };

    json!({
        "backgroundColor": "transparent",
        "title": {
            "text": chart_title,
            "subtext": subtext,
            "left": "center",
            "top": 8,
            "textStyle": {"color": "#e8c547", "fontSize": 15, "fontWeight": "bold"},
            "subtextStyle": {"color": "#8888aa", "fontSize": 11},
        },
        "legend": legend,
        "grid": {
            "top": if gauss { 130 } else { 110 },
            "bottom": 65,
            "left": 70,
            "right": 30,
            "containLabel": false,
        },
        "tooltip": {
            "trigger": "axis",
            "axisPointer": {"type": "cross", "lineStyle": {"color": "#8888cc"}},
            "backgroundColor": "#16213e",
            "borderColor": "#5555aa",
            "textStyle": {"color": "#c8c8e8"},
        },
        "xAxis": {
            "type": "value",
            "name": x_label,
            "nameLocation": "middle",
            "nameGap": 32,
            "nameTextStyle": {"color": "#c8c8e8"},
            "min": fixed(xmin, 6),
            "max": fixed(xmax, 6),
            "axisLine": {"lineStyle": {"color": "#5555aa"}},
            "axisTick": {"lineStyle": {"color": "#5555aa"}},
            "axisLabel": {"color": "#c8c8e8", "fontSize": 11},
            "splitLine": {"lineStyle": {"color": "#2e2e55", "type": "dashed"}},
        },
        "yAxis": {
            "type": "value",
            "name": ylabel,
            "nameLocation": "middle",
            "nameGap": 50,
            "nameTextStyle": {"color": "#c8c8e8"},
            "min": 0,
            "max": fixed(y_max, 8),
            "axisLine": {"lineStyle": {"color": "#5555aa"}},
            "axisTick": {"lineStyle": {"color": "#5555aa"}},
            "axisLabel": {"color": "#c8c8e8", "fontSize": 11},
            "splitLine": {"lineStyle": {"color": "#2e2e55", "type": "dashed"}},
        },
        "series": series,
    })
}

/// Samples a Gaussian zone with the Lua's exact point count and order.
fn sample_zone(from: f64, to: f64, mean: f64, stddev: f64) -> Vec<Value> {
    let samples = 800.0;
    let count = ((samples * (to - from) / (8.0 * stddev)).floor()).max(2.0);
    let step = (to - from) / count;
    let mut points = Vec::with_capacity(count as usize + 1);
    points.push(json!([
        fixed(from, 6),
        fixed(gauss_pdf(from, mean, stddev), 8)
    ]));
    let mut index = 1.0;
    while index < count {
        let x = from + index * step;
        points.push(json!([fixed(x, 6), fixed(gauss_pdf(x, mean, stddev), 8)]));
        index += 1.0;
    }
    points.push(json!([fixed(to, 6), fixed(gauss_pdf(to, mean, stddev), 8)]));
    points
}

/// `SAMPLES_G + 1` points over `mean ± 4σ`.
fn gaussian_line(xmin: f64, xmax: f64, mean: f64, stddev: f64) -> Vec<Value> {
    const SAMPLES: usize = 800;
    (0..=SAMPLES)
        .map(|index| {
            let x = xmin + index as f64 * (xmax - xmin) / SAMPLES as f64;
            json!([fixed(x, 6), fixed(gauss_pdf(x, mean, stddev), 8)])
        })
        .collect()
}

/// `%.Nf`-compatible rounding (format the exact double, parse it back).
fn fixed(value: f64, decimals: usize) -> f64 {
    format!("{value:.decimals$}").parse().unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{HistogramLabels, build as build_histogram, gauss_pdf, statistics};

    fn values() -> Vec<f64> {
        let path = format!(
            "{}/../../fixtures/sources/sparams/FO_high_vbe.mdm",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(path).expect("fixture");
        let parsed = crate::iccap::parse::parse_mdm(&text).expect("parse");
        let mut values = Vec::new();
        for block in &parsed.blocks {
            let index = block.column("ic").expect("ic column");
            for row in &block.rows {
                if let Some(value) = row.get(index).copied().flatten() {
                    values.push(value);
                }
            }
        }
        values
    }

    fn assert_close(actual: f64, expected: f64) {
        let tolerance = 1e-6_f64.max(1e-6 * expected.abs());
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} != {expected}"
        );
    }

    #[test]
    fn statistics_match_the_lua_histogram_evidence() {
        let evidence: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/p1/mdm-histogram.lua.json"
        ))
        .expect("evidence");
        let stats = statistics(&values()).expect("stats");
        let x = &evidence["xAxis"];
        let mean = (x["min"].as_f64().unwrap() + x["max"].as_f64().unwrap()) / 2.0;
        let stddev = (x["max"].as_f64().unwrap() - x["min"].as_f64().unwrap()) / 8.0;
        assert_eq!(stats.n, 145);
        assert_close(stats.mean, mean);
        assert_close(stats.stddev, stddev);
        let bins = evidence["series"][0]["data"].as_array().unwrap();
        assert_eq!(stats.bins.len(), bins.len());
        let first = bins[0].as_array().unwrap();
        assert_close(
            stats.bwidth,
            first[1].as_f64().unwrap() - first[0].as_f64().unwrap(),
        );
        assert_close(stats.axis_max, evidence["yAxis"]["max"].as_f64().unwrap());
        assert_close(
            stats.gauss_peak,
            gauss_pdf(stats.mean, stats.mean, stats.stddev),
        );
        for (bin, evidence_bin) in stats.bins.iter().zip(bins) {
            let evidence_bin = evidence_bin.as_array().unwrap();
            let center =
                (evidence_bin[0].as_f64().unwrap() + evidence_bin[1].as_f64().unwrap()) / 2.0;
            assert_close(bin.center, center);
            assert_close(bin.density, evidence_bin[2].as_f64().unwrap());
        }
    }

    #[test]
    fn labels_default_like_the_lua() {
        let labels = HistogramLabels {
            x_label: "",
            y_label: "",
            title: None,
            histogram_title: "",
            gauss_title: "",
            gauss: true,
        };
        let value = build_histogram(&values(), &labels);
        let x_name = value["xAxis"]["name"].as_str().unwrap();
        let y_name = value["yAxis"]["name"].as_str().unwrap();
        assert_eq!(x_name, "Values");
        assert_eq!(y_name, "Probability Density");
        assert_eq!(
            value["legend"][0]["data"][0]["name"],
            "Normalized Histogram"
        );
        assert_eq!(value["legend"][0]["data"][1]["name"], "Population Points");
        assert_eq!(value["series"][0]["name"], "Normalized Histogram");
    }

    #[test]
    fn gnuplot_labels_override_the_defaults() {
        let labels = HistogramLabels {
            x_label: "Ic (mA)",
            y_label: "Density",
            title: Some("Ic distribution"),
            histogram_title: "Bins",
            gauss_title: "Points",
            gauss: true,
        };
        let value = build_histogram(&values(), &labels);
        assert_eq!(value["xAxis"]["name"], "Ic (mA)");
        assert_eq!(value["yAxis"]["name"], "Density");
        assert_eq!(value["title"]["text"], "Ic distribution");
        assert_eq!(value["legend"][0]["data"][0]["name"], "Bins");
        assert_eq!(value["legend"][0]["data"][1]["name"], "Points");
        assert_eq!(value["series"][0]["name"], "Bins");
        assert!(
            value["series"]
                .as_array()
                .unwrap()
                .iter()
                .any(|series| series["name"] == "Points")
        );
    }

    #[test]
    fn mdm_labels_preserve_the_existing_shape() {
        let labels = HistogramLabels::mdm("ic", Some("Ic(Vc)"), false);
        let value = build_histogram(&values(), &labels);
        assert_eq!(value["xAxis"]["name"], "ic");
        assert_eq!(value["yAxis"]["name"], "Probability Density");
        assert_eq!(value["title"]["text"], "Ic(Vc)");
        assert_eq!(value["series"][0]["name"], "Normalized Histogram");
    }

    #[test]
    fn mdm_labels_keep_the_computed_title_on_empty_input() {
        let labels = HistogramLabels::mdm("ic", Some(""), false);
        let value = build_histogram(&values(), &labels);
        let title = value["title"]["text"].as_str().unwrap();
        assert!(
            title.starts_with("Distribution  N="),
            "unexpected title: {title}"
        );
    }

    #[test]
    fn fewer_than_two_values_has_no_statistics() {
        assert!(statistics(&[]).is_none());
        assert!(statistics(&[1.0]).is_none());
    }

    #[test]
    fn a_constant_population_keeps_a_unit_width() {
        let stats = statistics(&[4.0, 4.0, 4.0]).expect("stats");
        assert_eq!(stats.stddev, 0.0);
        assert_eq!(stats.gauss_peak, 0.0);
        assert_eq!(stats.bwidth, 1.0);
        assert_eq!(
            stats.bins,
            vec![super::Bin {
                center: 4.0,
                density: 1.0
            }]
        );
    }
}
