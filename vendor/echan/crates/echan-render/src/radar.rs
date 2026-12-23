// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Radar coordinate system: option + theme + viewport -> scene commands.
//!
//! Geometry, scale alignment, and painting follow the pinned ECharts 6.0.0
//! sources:
//!
//! * radar geometry — `src/coord/radar/Radar.ts` (`resize`, `coordToPoint`);
//! * indicator defaults and extent cross-zero — `src/coord/radar/RadarModel.ts`
//!   (`optionUpdated`) and `src/coord/axisModelCommonMixin.ts`;
//! * tick alignment — `src/coord/axisAlignTicks.ts#alignScaleTicks` against the
//!   dummy `[0, splitNumber]` scale in `Radar.ts#update`;
//! * split lines/areas — `src/component/radar/RadarView.ts`
//!   (`_buildSplitLineAndArea`);
//! * indicator axis lines and names — `src/component/radar/RadarView.ts`
//!   (`_buildAxes`) and `src/component/axis/AxisBuilder.ts#endTextLayout`;
//! * series polylines, areas, symbols, labels — `src/chart/radar/RadarView.ts`
//!   and `src/chart/radar/radarLayout.ts`.
//!
//! Radar is painter-independent: it only emits [`SceneCommand`]s. No fixture
//! identifiers ever select geometry (ADR-0062 discipline).

use echan_model::{DataItem, EChartsOption, Label, LineType, Radar, RadarIndicator, Series, Theme};
use serde_json::Value;

use crate::layout::split_color;
use crate::painter::TextMeasurer;
use crate::scale::{get_precision, nice, quantity_exponent, round};
use crate::scene::{
    Anchor, ChartScene, RadialGradient, SceneCommand, Shadow, TextBaseline, Viewport,
};

/// Whether the option describes a radar chart.
pub(crate) fn uses_radar(option: &EChartsOption) -> bool {
    option.series.iter().any(|series| series.kind() == "radar")
}

/// Resolved radar geometry in CSS pixels (`coord/radar/Radar.ts#resize`).
struct RadarGeometry {
    cx: f64,
    cy: f64,
    r0: f64,
    r: f64,
    shape: String,
    angles: Vec<f64>,
}

impl RadarGeometry {
    /// `Radar#coordToPoint`: `coord` is already a pixel radius.
    fn point(&self, coord: f64, indicator: usize) -> (f64, f64) {
        let angle = self.angles[indicator];
        (self.cx + coord * angle.cos(), self.cy - coord * angle.sin())
    }
}

fn resolve_geometry(radar: &Radar, indicators: usize, viewport: Viewport) -> RadarGeometry {
    let center = radar.center.unwrap_or([percent(50.0), percent(50.0)]);
    let cx = center[0].resolve(viewport.width);
    let cy = center[1].resolve(viewport.height);
    let view_size = viewport.width.min(viewport.height) / 2.0;
    let (r0, r) = match radar.radius.as_ref() {
        // `RadarModel.defaultOption.radius = '50%'`.
        None => (0.0, view_size * 0.5),
        Some(echan_model::Radius::One(radius)) => (0.0, radius.resolve(view_size)),
        Some(echan_model::Radius::Pair(radii)) => {
            let first = radii
                .first()
                .map(|value| value.resolve(view_size))
                .unwrap_or(0.0);
            let second = radii
                .get(1)
                .map(|value| value.resolve(view_size))
                .unwrap_or(first);
            (first, second)
        }
    };
    let start_angle = radar.start_angle.unwrap_or(90.0).to_radians();
    let angles = (0..indicators)
        .map(|index| {
            let angle =
                start_angle + index as f64 * std::f64::consts::PI * 2.0 / indicators.max(1) as f64;
            // `Radar.ts#resize` normalizes to `[-PI, PI]`.
            angle.sin().atan2(angle.cos())
        })
        .collect();
    RadarGeometry {
        cx,
        cy,
        r0,
        r,
        shape: radar.shape.clone().unwrap_or_else(|| "polygon".to_string()),
        angles,
    }
}

fn percent(value: f64) -> echan_model::Length {
    echan_model::Length::Percent(value)
}

/// One indicator scale after `alignScaleTicks` (`coord/axisAlignTicks.ts`).
#[derive(Debug, Clone)]
struct IndicatorScale {
    min: f64,
    max: f64,
    /// Tick interval; kept for the scale tests and future axis labels.
    #[allow(dead_code)]
    interval: f64,
    ticks: Vec<f64>,
}

impl IndicatorScale {
    fn normalize(&self, value: f64) -> f64 {
        if self.max == self.min {
            0.0
        } else {
            ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        }
    }
}

fn pixel_radius(geometry: &RadarGeometry, scale: &IndicatorScale, value: f64) -> f64 {
    geometry.r0 + scale.normalize(value) * (geometry.r - geometry.r0)
}

/// `RadarModel.optionUpdated`: a positive `max` without `min` pins `min` to 0,
/// and a negative `min` without `max` pins `max` to 0. ECharts tests the raw
/// values for truthiness, so `min: 0` counts as absent.
fn indicator_bounds(indicator: &RadarIndicator) -> (Option<f64>, Option<f64>) {
    let mut min = indicator.min;
    let mut max = indicator.max;
    if let Some(high) = max
        && high > 0.0
        && min.unwrap_or(0.0) == 0.0
    {
        min = Some(0.0);
    } else if let Some(low) = min
        && low < 0.0
        && max.unwrap_or(0.0) == 0.0
    {
        max = Some(0.0);
    }
    (min, max)
}

/// Union of the indicator values across every radar series bound to `radar_index`.
fn indicator_extent(option: &EChartsOption, radar_index: usize, indicator: usize) -> (f64, f64) {
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    for series in &option.series {
        if series.kind() != "radar"
            || series.coordinate_system.as_deref().unwrap_or("radar") != "radar"
            || series.radar_index.unwrap_or(0.0) as usize != radar_index
        {
            continue;
        }
        for item in series.data.iter().flatten() {
            if let Some(value) = item.pair(indicator) {
                min = min.min(value);
                max = max.max(value);
            }
        }
    }
    if !min.is_finite() || !max.is_finite() {
        (0.0, 1.0)
    } else {
        (min, max)
    }
}

/// `alignScaleTicks` against the dummy `[0, splitNumber]` scale. The dummy has
/// interval 1, so its `t0`/`t1` offsets are zero and the result is the aligned
/// extent/interval/ticks.
fn align_indicator_scale(
    data_min: f64,
    data_max: f64,
    user_min: Option<f64>,
    user_max: Option<f64>,
    split_number: f64,
    scale_flag: bool,
) -> IndicatorScale {
    let split_number = if split_number >= 1.0 {
        split_number
    } else {
        5.0
    };
    let mut min = user_min.unwrap_or(data_min);
    let mut max = user_max.unwrap_or(data_max);
    let fix_min = user_min.is_some();
    let fix_max = user_max.is_some();

    // `ScaleRawExtentInfo#calculate`: cross zero unless `scale` is true.
    if !scale_flag {
        if min > 0.0 && max > 0.0 && !fix_min {
            min = 0.0;
        }
        if min < 0.0 && max < 0.0 && !fix_max {
            max = 0.0;
        }
    }
    if !min.is_finite() || !max.is_finite() {
        min = 0.0;
        max = 1.0;
    }
    if min > max {
        std::mem::swap(&mut min, &mut max);
    }

    // `Interval.calcNiceExtent`.
    let (mut extent_min, mut extent_max) = (min, max);
    if extent_min == extent_max {
        if extent_min != 0.0 {
            let expand = extent_min.abs();
            if !fix_max {
                extent_max += expand / 2.0;
                extent_min -= expand / 2.0;
            } else {
                extent_min -= expand / 2.0;
            }
        } else {
            extent_max = 1.0;
        }
    }
    let span = extent_max - extent_min;
    let mut interval = nice(span / split_number, true);
    if interval == 0.0 || !interval.is_finite() {
        interval = 1.0;
    }
    let precision = get_precision(interval) + 2;
    let nice_min = round((extent_min / interval).ceil() * interval, precision);
    let nice_max = round((extent_max / interval).floor() * interval, precision);
    if !fix_min {
        extent_min = round((extent_min / interval).floor() * interval, precision);
    }
    if !fix_max {
        extent_max = round((extent_max / interval).ceil() * interval, precision);
    }

    // Raw extent used by the alignment cases. A fixed side follows the nice
    // extent; an open side keeps the data extent.
    let raw_min = if fix_min { extent_min } else { min };
    let raw_max = if fix_max { extent_max } else { max };
    let (mut aligned_min, mut aligned_max);
    if fix_min && fix_max {
        interval = (raw_max - raw_min) / split_number;
        aligned_min = raw_min;
        aligned_max = raw_max;
    } else if fix_min {
        aligned_min = raw_min;
        aligned_max = raw_min + interval * split_number;
        while aligned_max < raw_max && aligned_max.is_finite() && raw_max.is_finite() {
            interval = increase_interval(interval);
            aligned_max = raw_min + interval * split_number;
        }
    } else if fix_max {
        aligned_max = raw_max;
        aligned_min = raw_max - interval * split_number;
        while aligned_min > raw_min && aligned_min.is_finite() && raw_min.is_finite() {
            interval = increase_interval(interval);
            aligned_min = raw_max - interval * split_number;
        }
    } else {
        // `scale.getTicks().length - 1` on the nice extent.
        let mut tick_count = 0usize;
        let mut tick = nice_min;
        while tick <= nice_max + interval * 1e-9 {
            tick_count += 1;
            let next = round(tick + interval, precision);
            if next == tick {
                break;
            }
            tick = next;
        }
        let niced_split = tick_count.saturating_sub(1);
        if niced_split as f64 > split_number {
            interval = increase_interval(interval);
        }
        let range = interval * split_number;
        aligned_max = (raw_max / interval).ceil() * interval;
        aligned_min = round(aligned_max - range, 12);
        if aligned_min < 0.0 && raw_min >= 0.0 {
            aligned_min = 0.0;
            aligned_max = round(range, 12);
        } else if aligned_max > 0.0 && raw_max <= 0.0 {
            aligned_max = 0.0;
            aligned_min = -round(range, 12);
        }
    }

    let ticks = ticks_between(aligned_min, aligned_max, interval, precision);
    IndicatorScale {
        min: aligned_min,
        max: aligned_max,
        interval,
        ticks,
    }
}

fn increase_interval(interval: f64) -> f64 {
    let exp10 = 10f64.powi(quantity_exponent(interval));
    let mut fraction = interval / exp10;
    if fraction == 0.0 {
        fraction = 1.0;
    } else if fraction == 2.0 {
        fraction = 3.0;
    } else if fraction == 3.0 {
        fraction = 5.0;
    } else {
        fraction *= 2.0;
    }
    round(fraction * exp10, 12)
}

fn ticks_between(min: f64, max: f64, interval: f64, precision: usize) -> Vec<f64> {
    let mut ticks = Vec::new();
    if interval <= 0.0 {
        ticks.push(min);
        return ticks;
    }
    let mut tick = min;
    while tick <= max + interval * 1e-9 {
        ticks.push(if tick == -0.0 { 0.0 } else { tick });
        let next = round(tick + interval, precision);
        if next == tick {
            break;
        }
        tick = next;
    }
    if let Some(last) = ticks.last().copied()
        && max > last + interval * 1e-9
    {
        ticks.push(max);
    }
    ticks
}

/// Draw every radar component and the series bound to it.
pub(crate) fn layout_radar(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    let Some(radar_option) = option.radar.as_ref() else {
        return;
    };
    let radars = radar_option.all();
    if radars.is_empty() {
        return;
    }

    // Palette scope for `colorBy: 'data'`: data items share one palette across
    // every radar series (`visual/style.ts#dataColorPaletteTask`).
    let mut offsets = vec![0usize; option.series.len()];
    let mut count = 0usize;
    for (index, series) in option.series.iter().enumerate() {
        offsets[index] = count;
        if series.kind() == "radar" {
            count += series.data.len();
        }
    }

    for (radar_index, radar) in radars.iter().enumerate() {
        let indicators = &radar.indicator;
        if indicators.is_empty() {
            continue;
        }
        let geometry = resolve_geometry(radar, indicators.len(), viewport);
        let split_number = radar.split_number.unwrap_or(5.0);
        let scale_flag = radar.scale.unwrap_or(false);
        let scales: Vec<IndicatorScale> = indicators
            .iter()
            .enumerate()
            .map(|(index, indicator)| {
                let (data_min, data_max) = indicator_extent(option, radar_index, index);
                let (user_min, user_max) = indicator_bounds(indicator);
                align_indicator_scale(
                    data_min,
                    data_max,
                    user_min,
                    user_max,
                    split_number,
                    scale_flag,
                )
            })
            .collect();

        draw_split_area_and_lines(scene, radar, &geometry, &scales, theme);
        draw_axes(scene, radar, &geometry, theme, measurer);

        for (series_index, series) in option.series.iter().enumerate() {
            if series.kind() != "radar"
                || series.coordinate_system.as_deref().unwrap_or("radar") != "radar"
                || series.radar_index.unwrap_or(0.0) as usize != radar_index
            {
                continue;
            }
            draw_series(
                scene,
                option,
                theme,
                measurer,
                series,
                &geometry,
                &scales,
                offsets[series_index],
            );
        }
    }
}

fn color_list(value: Option<&Value>, fallback: &[String]) -> Vec<String> {
    match value {
        Some(Value::String(color)) => vec![color.clone()],
        Some(Value::Array(values)) => {
            let colors: Vec<String> = values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect();
            if colors.is_empty() {
                fallback.to_vec()
            } else {
                colors
            }
        }
        _ => fallback.to_vec(),
    }
}

fn draw_split_area_and_lines(
    scene: &mut ChartScene,
    radar: &Radar,
    geometry: &RadarGeometry,
    scales: &[IndicatorScale],
    theme: &Theme,
) {
    let show_lines = radar
        .split_line
        .as_ref()
        .and_then(|split| split.show)
        .unwrap_or(true);
    let show_area = radar
        .split_area
        .as_ref()
        .and_then(|split| split.show)
        .unwrap_or(true);
    let line_style = radar
        .split_line
        .as_ref()
        .and_then(|split| split.line_style.as_ref());
    let area_style = radar
        .split_area
        .as_ref()
        .and_then(|split| split.area_style.as_ref());

    let line_colors = line_style
        .and_then(|style| style.color.clone())
        .map(|color| vec![color])
        .unwrap_or_else(|| vec![theme.split_line.clone()]);
    let default_area = vec![
        theme.background_tint.clone(),
        theme.background_transparent.clone(),
    ];
    let area_colors = color_list(
        area_style.and_then(|style| style.color.as_ref()),
        &default_area,
    );
    let area_opacity = area_style.and_then(|style| style.opacity);
    let shadow = area_style.and_then(|style| shadow_from(&style.shadow));

    if geometry.shape == "circle" {
        let tick_scales = scales.first();
        let Some(scale) = tick_scales else {
            return;
        };
        let radii: Vec<f64> = scale
            .ticks
            .iter()
            .map(|tick| pixel_radius(geometry, scale, *tick))
            .collect();
        if show_area {
            for index in 0..radii.len().saturating_sub(1) {
                let inner = radii[index];
                let outer = radii[index + 1];
                if outer <= inner {
                    continue;
                }
                let (fill, alpha) = split_color(&area_colors[index % area_colors.len()]);
                scene.push(SceneCommand::PathStyled {
                    d: ring_path(geometry.cx, geometry.cy, inner, outer),
                    fill: Some(fill),
                    fill_opacity: area_opacity.or(alpha),
                    stroke: None,
                    stroke_width: 0.0,
                    stroke_dash: None,
                    transform: None,
                    shadow: shadow.clone(),
                });
            }
        }
        if show_lines {
            for (index, radius) in radii.iter().enumerate().skip(1) {
                if *radius <= 0.0 {
                    continue;
                }
                // `RadarView.ts#_buildSplitLineAndArea` cycles colours by tick.
                let (color, opacity) = split_color(&line_colors[index % line_colors.len()]);
                scene.push(SceneCommand::PathStroke {
                    d: circle_path(geometry.cx, geometry.cy, *radius),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(color),
                    stroke_width: 1.0,
                    stroke_dash: None,
                    stroke_opacity: opacity,
                    stroke_linecap: None,
                    stroke_linejoin: None,
                });
            }
        }
        return;
    }

    // Polygon shape: ring `i` samples tick `i` on every indicator axis.
    let real_split = scales
        .iter()
        .map(|scale| scale.ticks.len().saturating_sub(1))
        .min()
        .unwrap_or(0);
    let mut rings: Vec<Vec<(f64, f64)>> = Vec::new();
    for ring in 0..=real_split {
        let mut points = Vec::with_capacity(scales.len());
        for (indicator, scale) in scales.iter().enumerate() {
            let tick = scale.ticks.get(ring).copied().unwrap_or(scale.max);
            let radius = pixel_radius(geometry, scale, tick);
            points.push(geometry.point(radius, indicator));
        }
        rings.push(points);
    }

    if show_area {
        let mut groups: Vec<(usize, String)> = Vec::new();
        for ring in 1..rings.len() {
            let mut points = rings[ring].clone();
            if ring == 1 && geometry.r0 == 0.0 {
                // The innermost band collapses to the centre; ECharts appends
                // a single centre point rather than a zero-radius ring.
                points.push((geometry.cx, geometry.cy));
            } else {
                points.extend(rings[ring - 1].iter().rev().copied());
            }
            let color_index = (ring - 1) % area_colors.len();
            let path = polygon_path(&points);
            match groups.iter_mut().find(|(index, _)| *index == color_index) {
                Some((_, existing)) => existing.push_str(&path),
                None => groups.push((color_index, path)),
            }
        }
        for (color_index, path) in groups {
            let (fill, alpha) = split_color(&area_colors[color_index % area_colors.len()]);
            scene.push(SceneCommand::PathStyled {
                d: path,
                fill: Some(fill),
                fill_opacity: area_opacity.or(alpha),
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
                transform: None,
                shadow: shadow.clone(),
            });
        }
    }

    if show_lines {
        let mut groups: Vec<(usize, String)> = Vec::new();
        for (ring, points) in rings.iter().enumerate().skip(1) {
            let color_index = ring % line_colors.len();
            let path = polygon_path(points);
            match groups.iter_mut().find(|(index, _)| *index == color_index) {
                Some((_, existing)) => existing.push_str(&path),
                None => groups.push((color_index, path)),
            }
        }
        for (color_index, path) in groups {
            let (color, opacity) = split_color(&line_colors[color_index % line_colors.len()]);
            scene.push(SceneCommand::PathStroke {
                d: path,
                fill: None,
                fill_opacity: None,
                stroke: Some(color),
                stroke_width: 1.0,
                stroke_dash: None,
                stroke_opacity: opacity,
                stroke_linecap: None,
                stroke_linejoin: None,
            });
        }
    }
}

fn draw_axes(
    scene: &mut ChartScene,
    radar: &Radar,
    geometry: &RadarGeometry,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    let axis_line_show = radar
        .axis_line
        .as_ref()
        .and_then(|line| match line.show {
            Some(echan_model::ShowOrAuto::Bool(value)) => Some(value),
            _ => None,
        })
        .unwrap_or(true);
    let axis_line_style = radar
        .axis_line
        .as_ref()
        .and_then(|line| line.line_style.as_ref());
    let (axis_line_color, axis_line_opacity) = axis_line_style
        .and_then(|style| style.color.as_deref())
        .map(split_color)
        .unwrap_or_else(|| ("#cfd2d7".to_string(), None));
    let axis_line_width = axis_line_style.and_then(|style| style.width).unwrap_or(1.0);

    let name_show = radar
        .axis_name
        .as_ref()
        .and_then(|name| name.show)
        .unwrap_or(true);
    let name_gap = radar.axis_name_gap.unwrap_or(15.0);
    let name_style = radar.axis_name.as_ref();
    let name_font = name_style
        .and_then(|name| name.font_size)
        .unwrap_or(theme.font_size as f64);
    let name_color = name_style
        .and_then(|name| name.color.clone())
        .unwrap_or_else(|| theme.axis_label.clone());
    let (pad_v, pad_h) = name_style
        .and_then(|name| name.padding.as_ref())
        .map(padding)
        .unwrap_or((0.0, 0.0));
    let border_radius = name_style
        .and_then(|name| name.border_radius.as_ref())
        .map(radius_value)
        .unwrap_or(0.0);
    let background = name_style.and_then(|name| name.background_color.clone());
    let border_color = name_style.and_then(|name| name.border_color.clone());
    let border_width = name_style.and_then(|name| name.border_width).unwrap_or(0.0);

    for (indicator, angle) in geometry.angles.iter().enumerate() {
        if axis_line_show {
            let end = geometry.point(geometry.r, indicator);
            let (x1, y1, x2, y2) =
                crisp_segment(geometry.cx, geometry.cy, end.0, end.1, axis_line_width);
            scene.push(SceneCommand::PathStroke {
                d: format!("M{} {}L{} {}", num(x1), num(y1), num(x2), num(y2)),
                fill: None,
                fill_opacity: None,
                stroke: Some(axis_line_color.clone()),
                stroke_width: axis_line_width,
                stroke_dash: None,
                stroke_opacity: axis_line_opacity,
                stroke_linecap: Some("round".to_string()),
                stroke_linejoin: None,
            });
        }

        if !name_show {
            continue;
        }
        let Some(raw_name) = radar.indicator.get(indicator).and_then(|i| i.label()) else {
            continue;
        };
        let mut text = raw_name.to_string();
        if let Some(formatter) = name_style.and_then(|name| name.formatter.as_ref()) {
            text = formatter.replace("{value}", &text);
        }
        if text.is_empty() {
            continue;
        }

        let radius = geometry.r + name_gap;
        let anchor_point = (
            geometry.cx + radius * angle.cos(),
            geometry.cy - radius * angle.sin(),
        );
        let layout = end_text_layout(*angle);
        let box_height = name_font + pad_v * 2.0;
        let text_width = measurer.measure(&text, name_font).0;
        let box_width = text_width + pad_h * 2.0;

        let (text_x, text_y, box_x, box_y, anchor) = match layout.align {
            Anchor::Middle => {
                let text_y = match layout.vertical {
                    Vertical::Top => anchor_point.1 + box_height / 2.0,
                    Vertical::Bottom => anchor_point.1 - box_height / 2.0,
                    Vertical::Middle => anchor_point.1,
                };
                (
                    anchor_point.0,
                    text_y,
                    anchor_point.0 - box_width / 2.0,
                    text_y - box_height / 2.0,
                    Anchor::Middle,
                )
            }
            Anchor::Start => {
                let text_x = anchor_point.0 + pad_h;
                (
                    text_x,
                    anchor_point.1,
                    anchor_point.0,
                    anchor_point.1 - box_height / 2.0,
                    Anchor::Start,
                )
            }
            Anchor::End => {
                let text_x = anchor_point.0 - pad_h;
                (
                    text_x,
                    anchor_point.1,
                    anchor_point.0 - box_width,
                    anchor_point.1 - box_height / 2.0,
                    Anchor::End,
                )
            }
        };

        if background.is_some() || border_color.is_some() {
            scene.push(SceneCommand::Path {
                d: rounded_rect_path(box_x, box_y, box_width, box_height, border_radius),
                fill: background.clone(),
                fill_opacity: None,
                stroke: border_color.clone(),
                stroke_width: if border_color.is_some() {
                    border_width
                } else {
                    0.0
                },
                stroke_dash: None,
            });
        }

        scene.push(SceneCommand::Text {
            x: text_x,
            y: text_y,
            text,
            fill: name_color.clone(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size: name_font,
            font_weight: name_style.and_then(|name| name.font_weight.clone()),
            anchor,
            baseline: TextBaseline::Central,
            rotate: 0.0,
        });
    }
}

#[derive(Debug, Clone, Copy)]
enum Vertical {
    Top,
    Middle,
    Bottom,
}

struct NameLayout {
    align: Anchor,
    vertical: Vertical,
}

/// `AxisBuilder.ts#endTextLayout` for `nameLocation: 'end'` with
/// `textRotate = 0` and a non-inverted extent. The axis rotation is removed by
/// zrender's `decomposeTransform`, so the name stays upright.
fn end_text_layout(angle: f64) -> NameLayout {
    let rotation_diff = rem_radian(-angle);
    let half_pi = std::f64::consts::FRAC_PI_2;
    let three_half_pi = std::f64::consts::PI * 1.5;
    if (rotation_diff - half_pi).abs() < 1e-6 {
        NameLayout {
            align: Anchor::Middle,
            vertical: Vertical::Top,
        }
    } else if (rotation_diff - three_half_pi).abs() < 1e-6 {
        NameLayout {
            align: Anchor::Middle,
            vertical: Vertical::Bottom,
        }
    } else {
        let align = if rotation_diff < three_half_pi && rotation_diff > half_pi {
            Anchor::End
        } else {
            Anchor::Start
        };
        NameLayout {
            align,
            vertical: Vertical::Middle,
        }
    }
}

fn rem_radian(radian: f64) -> f64 {
    let two_pi = std::f64::consts::PI * 2.0;
    let mut value = radian % two_pi;
    if value < 0.0 {
        value += two_pi;
    }
    value
}

fn padding(value: &Value) -> (f64, f64) {
    match value {
        Value::Number(number) => {
            let value = number.as_f64().unwrap_or(0.0);
            (value, value)
        }
        Value::Array(values) => {
            let numbers: Vec<f64> = values.iter().filter_map(Value::as_f64).collect();
            match numbers.as_slice() {
                [all] => (*all, *all),
                [vertical, horizontal, ..] => (*vertical, *horizontal),
                _ => (0.0, 0.0),
            }
        }
        _ => (0.0, 0.0),
    }
}

fn radius_value(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::Array(values) => values.first().and_then(Value::as_f64).unwrap_or(0.0),
        _ => 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_series(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    series: &Series,
    geometry: &RadarGeometry,
    scales: &[IndicatorScale],
    color_offset: usize,
) {
    for (data_index, item) in series.data.iter().enumerate() {
        let Some(item) = item else {
            continue;
        };
        let color = data_color(option, theme, item, color_offset + data_index);
        let mut points = Vec::with_capacity(scales.len());
        for (indicator, scale) in scales.iter().enumerate() {
            let Some(value) = item.pair(indicator) else {
                points.push((geometry.cx, geometry.cy));
                continue;
            };
            let radius = pixel_radius(geometry, scale, value);
            points.push(geometry.point(radius, indicator));
        }
        let Some(first) = points.first().copied() else {
            continue;
        };
        let mut closed = points.clone();
        closed.push(first);

        let named = match item {
            DataItem::Object(named) => Some(named),
            _ => None,
        };
        let line_style = named
            .and_then(|named| named.line_style.as_deref())
            .or(series.line_style.as_ref());
        let raw_stroke = line_style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| color.clone());
        let (stroke, stroke_opacity) = split_color(&raw_stroke);
        let width = line_style.and_then(|style| style.width).unwrap_or(2.0);
        let dash = line_dash(line_style.and_then(|style| style.line_type));
        scene.push(SceneCommand::PathStroke {
            d: polyline_path(&closed, false),
            fill: None,
            fill_opacity: None,
            stroke: Some(stroke.clone()),
            stroke_width: width,
            stroke_dash: dash,
            stroke_opacity,
            stroke_linecap: None,
            stroke_linejoin: Some("round".to_string()),
        });

        let area_style = named
            .and_then(|named| named.area_style.as_deref())
            .or(series.area_style.as_ref());
        if let Some(area) = area_style {
            draw_area(scene, area, &closed, &color);
        }

        let symbol = named
            .and_then(|named| named.symbol.as_deref())
            .or(series.symbol.as_deref())
            .unwrap_or("circle");
        let symbol_size = named
            .and_then(|named| named.symbol_size)
            .or(series.symbol_size)
            .map(|size| (size.width(), size.height()))
            .unwrap_or((8.0, 8.0));
        let symbol_fill = named
            .and_then(|named| named.item_style.as_ref())
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| color.clone());

        for (indicator, point) in points.iter().enumerate() {
            if symbol != "none" && symbol_size.0 > 0.0 && symbol_size.1 > 0.0 {
                draw_symbol(scene, symbol, *point, symbol_size, &symbol_fill);
            }
            let label = named
                .and_then(|named| named.label.as_deref())
                .or(series.label.as_ref());
            if let Some(label) = label {
                draw_label(
                    scene,
                    theme,
                    measurer,
                    label,
                    series,
                    item,
                    indicator,
                    *point,
                    symbol_size,
                );
            }
        }
    }
}

fn draw_area(
    scene: &mut ChartScene,
    area: &echan_model::AreaStyle,
    points: &[(f64, f64)],
    color: &str,
) {
    let opacity = area.opacity.unwrap_or(0.7);
    let path = polyline_path(points, true);
    match area.color.as_ref() {
        Some(Value::String(value)) => {
            let (fill, alpha) = split_color(value);
            scene.push(SceneCommand::Path {
                d: path,
                fill: Some(fill),
                fill_opacity: Some(opacity * alpha.unwrap_or(1.0)),
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
            });
        }
        Some(Value::Object(object))
            if object.get("type").and_then(Value::as_str) == Some("radial") =>
        {
            let gradient = radial_gradient(object);
            scene.push(SceneCommand::RadialGradientPath {
                d: path,
                gradient,
                fill_opacity: Some(opacity),
            });
        }
        _ => {
            let (fill, alpha) = split_color(color);
            scene.push(SceneCommand::Path {
                d: path,
                fill: Some(fill),
                fill_opacity: Some(opacity * alpha.unwrap_or(1.0)),
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
            });
        }
    }
}

fn radial_gradient(object: &serde_json::Map<String, Value>) -> RadialGradient {
    let number = |key: &str| object.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let stops = object
        .get("colorStops")
        .and_then(Value::as_array)
        .map(|stops| {
            stops
                .iter()
                .filter_map(|stop| {
                    let offset = stop.get("offset").and_then(Value::as_f64)?;
                    let color = stop.get("color").and_then(Value::as_str)?;
                    let (fill, alpha) = split_color(color);
                    Some((offset, fill, alpha.unwrap_or(1.0)))
                })
                .collect()
        })
        .unwrap_or_default();
    RadialGradient {
        cx: number("x"),
        cy: number("y"),
        r: object.get("r").and_then(Value::as_f64).unwrap_or(1.0),
        stops,
    }
}

fn draw_symbol(
    scene: &mut ChartScene,
    symbol: &str,
    point: (f64, f64),
    size: (f64, f64),
    fill: &str,
) {
    match symbol {
        "rect" => {
            scene.push(SceneCommand::PathStyled {
                d: "M-1 -1l2 0l0 2l-2 0Z".to_string(),
                fill: Some(fill.to_string()),
                fill_opacity: None,
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
                transform: Some([size.0 / 2.0, 0.0, 0.0, size.1 / 2.0, point.0, point.1]),
                shadow: None,
            });
        }
        "none" => {}
        _ => {
            scene.push(SceneCommand::Circle {
                cx: point.0,
                cy: point.1,
                r: size.0.min(size.1) / 2.0,
                fill: Some(fill.to_string()),
                fill_opacity: None,
                stroke: None,
                stroke_width: 0.0,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_label(
    scene: &mut ChartScene,
    theme: &Theme,
    _measurer: &dyn TextMeasurer,
    label: &Label,
    series: &Series,
    item: &DataItem,
    indicator: usize,
    point: (f64, f64),
    symbol_size: (f64, f64),
) {
    if label.show != Some(true) {
        return;
    }
    let Some(value) = item.pair(indicator) else {
        return;
    };
    let value_text = if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    };
    let name = item.name().unwrap_or("");
    let series_name = series.name.as_deref().unwrap_or("");
    let mut text = value_text.clone();
    if let Some(formatter) = label.formatter.as_deref() {
        text = formatter
            .replace("{value}", &value_text)
            .replace("{c}", &value_text)
            .replace("{b}", name)
            .replace("{a}", series_name);
    }
    if text.is_empty() {
        return;
    }
    let font_size = label.font_size.unwrap_or(theme.font_size as f64);
    let position = label.position.as_deref().unwrap_or("top");
    let distance = label.distance.unwrap_or(5.0);
    let half = symbol_size.0.max(symbol_size.1) / 2.0;
    let (offset_x, offset_y, anchor) = match position {
        "left" => (-(half + distance), 0.0, Anchor::End),
        "right" => (half + distance, 0.0, Anchor::Start),
        "bottom" => (0.0, half + distance + 6.0, Anchor::Middle),
        "inside" => (0.0, 0.0, Anchor::Middle),
        _ => (0.0, -(half + distance + 6.0), Anchor::Middle),
    };
    let fill = label
        .color
        .clone()
        .unwrap_or_else(|| theme.label_color.clone());
    let halo = if label.color.is_none() {
        Some("rgba(255,255,255,1)".to_string())
    } else {
        None
    };
    scene.push(SceneCommand::Text {
        x: point.0 + offset_x,
        y: point.1 + offset_y,
        text,
        fill,
        fill_opacity: None,
        stroke: halo.clone(),
        stroke_width: if halo.is_some() { 2.0 } else { 0.0 },
        stroke_opacity: None,
        font_size,
        font_weight: label.font_weight.clone(),
        anchor,
        baseline: TextBaseline::Central,
        rotate: 0.0,
    });
}

/// `visual/style.ts#dataColorPaletteTask`: each data item takes the next palette
/// entry in series order, unless `itemStyle.color` overrides it.
pub(crate) fn radar_data_color(option: &EChartsOption, theme: &Theme, index: usize) -> String {
    option
        .color
        .as_ref()
        .filter(|palette| !palette.is_empty())
        .map(|palette| palette[index % palette.len()].clone())
        .unwrap_or_else(|| theme.palette[index % theme.palette.len()].clone())
}

fn data_color(option: &EChartsOption, theme: &Theme, item: &DataItem, index: usize) -> String {
    item.color()
        .unwrap_or_else(|| radar_data_color(option, theme, index))
}

fn line_dash(line_type: Option<LineType>) -> Option<Vec<f64>> {
    match line_type {
        Some(LineType::Dashed) => Some(vec![8.0, 4.0]),
        Some(LineType::Dotted) => Some(vec![2.0, 2.0]),
        _ => None,
    }
}

fn shadow_from(style: &echan_model::ShadowStyle) -> Option<Shadow> {
    let blur = style.shadow_blur.unwrap_or(0.0);
    let offset_x = style.shadow_offset_x.unwrap_or(0.0);
    let offset_y = style.shadow_offset_y.unwrap_or(0.0);
    if blur == 0.0 && offset_x == 0.0 && offset_y == 0.0 {
        return None;
    }
    let color = style.shadow_color.as_deref()?;
    let (color, opacity) = split_color(color);
    Some(Shadow {
        color,
        opacity: opacity.unwrap_or(1.0),
        blur,
        offset_x,
        offset_y,
    })
}

fn polyline_path(points: &[(f64, f64)], close: bool) -> String {
    let mut path = String::new();
    for (index, (x, y)) in points.iter().enumerate() {
        if index == 0 {
            path.push_str(&format!("M{} {}", num(*x), num(*y)));
        } else {
            path.push_str(&format!("L{} {}", num(*x), num(*y)));
        }
    }
    if close {
        path.push('Z');
    }
    path
}

fn polygon_path(points: &[(f64, f64)]) -> String {
    if points.is_empty() {
        return String::new();
    }
    polyline_path(points, true)
}

fn circle_path(cx: f64, cy: f64, radius: f64) -> String {
    format!(
        "M{} {}A{} {} 0 1 1 {} {}A{} {} 0 1 1 {} {}Z",
        num(cx + radius),
        num(cy),
        num(radius),
        num(radius),
        num(cx - radius),
        num(cy),
        num(radius),
        num(radius),
        num(cx + radius),
        num(cy),
    )
}

fn ring_path(cx: f64, cy: f64, inner: f64, outer: f64) -> String {
    if inner <= 0.0 {
        return circle_path(cx, cy, outer);
    }
    format!(
        "{}M{} {}A{} {} 0 1 0 {} {}A{} {} 0 1 0 {} {}Z",
        circle_path(cx, cy, outer),
        num(cx + inner),
        num(cy),
        num(inner),
        num(inner),
        num(cx - inner),
        num(cy),
        num(inner),
        num(inner),
        num(cx + inner),
        num(cy),
    )
}

fn rounded_rect_path(x: f64, y: f64, width: f64, height: f64, radius: f64) -> String {
    crate::layout::rounded_rect_path(x, y, width, height, radius)
}

/// zrender `subPixelOptimize`: snap the constant coordinate of an axis-aligned
/// line onto a half-pixel edge for odd widths.
fn crisp(value: f64, width: f64) -> f64 {
    if width <= 0.0 {
        return value;
    }
    let doubled = (value * 2.0).round();
    if (doubled + width.round()).rem_euclid(2.0) == 0.0 {
        doubled / 2.0
    } else {
        (doubled + 1.0) / 2.0
    }
}

fn crisp_segment(x1: f64, y1: f64, x2: f64, y2: f64, width: f64) -> (f64, f64, f64, f64) {
    if (y1 - y2).abs() < 1e-9 {
        let y = crisp(y1, width);
        (x1, y, x2, y)
    } else if (x1 - x2).abs() < 1e-9 {
        let x = crisp(x1, width);
        (x, y1, x, y2)
    } else {
        (x1, y1, x2, y2)
    }
}

fn num(value: f64) -> String {
    crate::painter::num(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scale_for(min: f64, max: f64, split: f64) -> IndicatorScale {
        align_indicator_scale(min, max, None, None, split, false)
    }

    #[test]
    fn aligns_cross_zero_scale_to_dummy_split_number() {
        // graph_23 radar 1, indicator 0: data [60, 100] -> [0, 120] step 30.
        let scale = scale_for(60.0, 100.0, 4.0);
        assert_eq!(scale.min, 0.0);
        assert_eq!(scale.max, 120.0);
        assert_eq!(scale.interval, 30.0);
        assert_eq!(scale.ticks, vec![0.0, 30.0, 60.0, 90.0, 120.0]);
    }

    #[test]
    fn negative_extent_crosses_zero() {
        // graph_23 radar 1, indicator 3: data [-100, -80] -> [-120, 0] step 30.
        let scale = scale_for(-100.0, -80.0, 4.0);
        assert_eq!(scale.min, -120.0);
        assert_eq!(scale.max, 0.0);
        assert_eq!(scale.ticks, vec![-120.0, -90.0, -60.0, -30.0, 0.0]);
    }

    #[test]
    fn fixed_bounds_divide_exactly() {
        // graph_23 radar 2, indicator 5: max 72 with min pinned to 0 -> step 14.4.
        let scale = align_indicator_scale(60.0, 70.0, Some(0.0), Some(72.0), 5.0, false);
        assert_eq!(scale.min, 0.0);
        assert_eq!(scale.max, 72.0);
        assert!((scale.interval - 14.4).abs() < 1e-9);
        assert_eq!(scale.ticks.len(), 6);
    }

    #[test]
    fn end_text_layout_matches_axis_builder() {
        // Upward axis: 270° rotation difference -> centre/bottom.
        let up = end_text_layout(std::f64::consts::FRAC_PI_2);
        assert_eq!(up.align, Anchor::Middle);
        assert!(matches!(up.vertical, Vertical::Bottom));
        // 162° axis: end anchor, middle.
        let left = end_text_layout(162f64.to_radians());
        assert_eq!(left.align, Anchor::End);
        assert!(matches!(left.vertical, Vertical::Middle));
    }

    #[test]
    fn positive_max_pins_zero_min() {
        // `RadarModel.optionUpdated`: `{ max: 150 }` means `[0, 150]`.
        let indicator = RadarIndicator {
            max: Some(150.0),
            ..Default::default()
        };
        assert_eq!(indicator_bounds(&indicator), (Some(0.0), Some(150.0)));
    }

    #[test]
    fn geometry_places_first_indicator_up() {
        let radar = Radar {
            center: Some([
                echan_model::Length::Percent(25.0),
                echan_model::Length::Percent(50.0),
            ]),
            radius: Some(echan_model::Radius::One(echan_model::Length::Px(120.0))),
            ..Default::default()
        };
        let geometry = resolve_geometry(&radar, 5, Viewport::new(800.0, 500.0));
        let (x, y) = geometry.point(geometry.r, 0);
        assert!((x - 200.0).abs() < 1e-9);
        assert!((y - 130.0).abs() < 1e-9);
    }
}
