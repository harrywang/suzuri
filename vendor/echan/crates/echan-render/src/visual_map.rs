// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Continuous `visualMap` component.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 sources:
//!
//! * bar size, orientation and placement — `component/visualMap/ContinuousModel.ts`
//!   (`DEFAULT_BAR_BOUND = [20, 140]`), `ContinuousView.ts#_renderBar` and
//!   `VisualMapView.ts#positionGroup`;
//! * handle geometry, `handleSize: '120%'`, the default `path://` pill and the
//!   handle labels — `ContinuousView.ts#_createHandle`/`_updateHandle`;
//! * the 101-stop gradient — `ContinuousView.ts#_makeColorGradient`;
//! * colour interpolation — `visual/VisualMapping.ts` and zrender
//!   `tool/color.ts#fastLerp` (`Math.round` per channel);
//! * layout keywords — `util/layout.ts#getLayoutRect`/`positionElement`.
//!
//! The component paints a static snapshot: hover, dragging and the indicator are
//! out of scope.

use echan_model::{DataItem, EChartsOption, Length, Position, Theme, VisualMap};
use serde_json::Value;

use crate::layout::{parse_color, rounded_rect_path};
use crate::painter::TextMeasurer;
use crate::scene::{Anchor, ChartScene, LinearGradient, SceneCommand, TextBaseline, Viewport};

/// Default out-of-range colour (`tokens.color.disabled` = neutral20).
const OUT_OF_RANGE: &str = "#cfd2d7";
const DEFAULT_PADDING: f64 = 15.0;
const DEFAULT_ITEM_WIDTH: f64 = 20.0;
const DEFAULT_ITEM_HEIGHT: f64 = 140.0;
/// Intrinsic aspect ratio of the default handle pill (`29 x 7`).
const HANDLE_ASPECT: f64 = 7.0 / 29.0;

/// A continuous colour ramp resolved from `visualMap.inRange.color`.
#[derive(Debug, Clone)]
pub struct ColorRamp {
    pub min: f64,
    pub max: f64,
    /// Parsed `(r, g, b)` stops, evenly spaced (`VisualMapping.ts`).
    pub colors: Vec<(f64, f64, f64)>,
    /// Colour used when `inRange.color` is absent; the series keeps its own
    /// colour in that case.
    pub fallback: String,
}

impl ColorRamp {
    /// Resolve the ramp from the option document.
    ///
    /// `min`/`max` default to the extent of the heatmap values
    /// (`VisualMapModel.ts#getExtent`). A missing `inRange.color` keeps the
    /// series colour, which is what ECharts does when the visual map does not
    /// declare a colour visual.
    pub fn from_option(map: &VisualMap, option: &EChartsOption, fallback: &str) -> Self {
        let values: Vec<f64> = option
            .series
            .iter()
            .filter(|series| series.kind() == "heatmap")
            .flat_map(|series| series.data.iter().flatten().filter_map(|item| item.value()))
            .collect();
        let data_min = values.iter().copied().fold(f64::INFINITY, f64::min);
        let data_max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let min = map
            .min
            .unwrap_or(if data_min.is_finite() { data_min } else { 0.0 });
        let max = map
            .max
            .unwrap_or(if data_max.is_finite() { data_max } else { 1.0 });
        let raw: Vec<String> = match map.in_range.as_ref().and_then(|range| range.color.as_ref()) {
            Some(Value::String(color)) => vec![color.clone()],
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        let colors = raw
            .iter()
            .filter_map(|color| parse_color(color))
            .map(|(red, green, blue, _)| (red, green, blue))
            .collect();
        Self {
            min,
            max,
            colors,
            fallback: fallback.to_string(),
        }
    }

    /// `VisualMapping.ts#_normalizedToVisual.linear` + zrender `fastLerp`.
    pub fn color(&self, value: f64) -> String {
        if self.colors.is_empty() || (self.max - self.min).abs() < f64::EPSILON {
            return self.fallback.clone();
        }
        let normalized = ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0);
        let scaled = normalized * (self.colors.len() - 1) as f64;
        let left = scaled.floor() as usize;
        let right = (left + 1).min(self.colors.len() - 1);
        let delta = scaled - left as f64;
        let (r0, g0, b0) = self.colors[left];
        let (r1, g1, b1) = self.colors[right];
        let channel = |a: f64, b: f64| clamp_byte(a + (b - a) * delta);
        format!(
            "rgb({},{},{})",
            channel(r0, r1),
            channel(g0, g1),
            channel(b0, b1)
        )
    }
}

/// zrender `clampCssByte`: `Math.round`, clamped to `0..=255`.
fn clamp_byte(value: f64) -> i64 {
    ((value + 0.5).floor() as i64).clamp(0, 255)
}

/// Resolved visualMap geometry in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualMapLayout {
    /// Group origin (the local `(0, 0)` of the bar group).
    pub x: f64,
    pub y: f64,
    /// Bar thickness (`itemSize[0]`).
    pub thickness: f64,
    /// Bar length (`itemSize[1]`).
    pub length: f64,
    pub horizontal: bool,
    /// `scaleX` of the bar group: `1` for bottom/left, `-1` for top/right.
    pub scale_x: f64,
}

impl VisualMapLayout {
    /// World point for a position along the bar (`0..=length`).
    pub fn bar_point(&self, along: f64, across: f64) -> (f64, f64) {
        if self.horizontal {
            (self.x + along, self.y - self.thickness / 2.0 + across)
        } else {
            (
                self.x + self.scale_x * (self.thickness / 2.0 + across),
                self.y - along,
            )
        }
    }

    /// Bar rectangle in world coordinates: `(x, y, width, height)`.
    pub fn bar_rect(&self) -> (f64, f64, f64, f64) {
        if self.horizontal {
            (self.x, self.y - self.thickness, self.length, self.thickness)
        } else if self.scale_x > 0.0 {
            (self.x, self.y - self.length, self.thickness, self.length)
        } else {
            (
                self.x - self.thickness,
                self.y - self.length,
                self.thickness,
                self.length,
            )
        }
    }
}

/// Resolve the bar geometry for one visualMap component.
pub fn resolve_layout(
    map: &VisualMap,
    ramp: &ColorRamp,
    viewport: Viewport,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) -> VisualMapLayout {
    let thickness = map.item_width.unwrap_or(DEFAULT_ITEM_WIDTH);
    let length = map.item_height.unwrap_or(DEFAULT_ITEM_HEIGHT);
    let horizontal = map.orient.as_deref() == Some("horizontal");
    let font_size = map
        .text_style
        .as_ref()
        .and_then(|style| style.font_size)
        .unwrap_or(theme.font_size as f64);
    let use_handle = map.calculable.unwrap_or(false);
    let precision = map.precision.unwrap_or(0.0).max(0.0) as usize;
    let label_texts = [
        format_value(ramp.min, precision),
        format_value(ramp.max, precision),
    ];
    let handle_size = handle_size(map, thickness);
    let padding = map.padding.as_ref().map(normalize_padding).unwrap_or((
        DEFAULT_PADDING,
        DEFAULT_PADDING,
        DEFAULT_PADDING,
        DEFAULT_PADDING,
    ));

    // `getItemAlign` for the two positions this subset admits.
    let scale_x = if horizontal {
        if matches!(map.top, Some(Position::Px(value)) if value + thickness / 2.0 < viewport.height / 2.0)
            && map.bottom.is_none()
        {
            -1.0
        } else {
            1.0
        }
    } else if map.right.is_some() && map.left.is_none() {
        -1.0
    } else {
        1.0
    };

    // Group-space bounds, before the group position is applied.
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut include = |x: f64, y: f64| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    let bar = if horizontal {
        [
            (0.0, -scale_x * 0.0),
            (length, 0.0),
            (length, -scale_x * thickness),
            (0.0, -scale_x * thickness),
        ]
    } else {
        [
            (0.0, 0.0),
            (scale_x * thickness, 0.0),
            (scale_x * thickness, -length),
            (0.0, -length),
        ]
    };
    for (x, y) in bar {
        include(x, y);
    }

    // `visualMap.text` end labels (`ContinuousView.ts#_renderEndsText`). The
    // first entry labels the high end, so the low end uses `text[1]`.
    if let Some(texts) = &map.text {
        let text_gap = map.text_gap.unwrap_or(10.0);
        for index in 0..2 {
            let text = texts.get(1 - index).map(String::as_str).unwrap_or("");
            if text.is_empty() {
                continue;
            }
            let (x, y) = end_text_position(horizontal, scale_x, thickness, length, text_gap, index);
            let (width, height) = measurer.measure(text, font_size);
            let (left, right) = if horizontal {
                if index == 0 {
                    (x - width, x)
                } else {
                    (x, x + width)
                }
            } else {
                (x - width / 2.0, x + width / 2.0)
            };
            let (top, bottom) = if horizontal {
                (y - height / 2.0, y + height / 2.0)
            } else if index == 0 {
                (y - height, y)
            } else {
                (y, y + height)
            };
            include(left, top);
            include(right, bottom);
        }
    }

    // Handle pills sit at both ends of the bar; their labels extend past the
    // bar by `handleSize` (`ContinuousView.ts#_createHandle`). Handles only
    // exist when `calculable` is set (`ContinuousView.ts#_buildView`).
    if use_handle {
        let half_handle = handle_size / 2.0;
        let half_thickness = handle_size * HANDLE_ASPECT / 2.0;
        for (index, along) in [0.0, length].into_iter().enumerate() {
            let (cx, cy) = if horizontal {
                (along, -scale_x * thickness / 2.0)
            } else {
                (scale_x * thickness / 2.0, -along)
            };
            // The pill is perpendicular to the bar: its long axis runs across
            // the bar, so the half extents swap with the orientation.
            let (half_x, half_y) = if horizontal {
                (half_thickness, half_handle)
            } else {
                (half_handle, half_thickness)
            };
            for (dx, dy) in [
                (-half_x, -half_y),
                (half_x, -half_y),
                (half_x, half_y),
                (-half_x, half_y),
            ] {
                include(cx + dx, cy + dy);
            }

            let (label_x, label_y) = if horizontal {
                (along, -scale_x * (thickness / 2.0 + handle_size))
            } else {
                (scale_x * (thickness / 2.0 + handle_size), -along)
            };
            let (width, _) = measurer.measure(&label_texts[index], font_size);
            include(label_x - width / 2.0, label_y - font_size / 2.0);
            include(label_x + width / 2.0, label_y + font_size / 2.0);
        }
    }

    let content_width = max_x - min_x;
    let content_height = max_y - min_y;
    let rect_x = box_x(map, viewport, content_width, padding);
    let rect_y = box_y(map, viewport, content_height, padding);
    VisualMapLayout {
        x: rect_x - min_x,
        y: rect_y - min_y,
        thickness,
        length,
        horizontal,
        scale_x,
    }
}

/// Group-local position of one end label (`_renderEndsText` + the bar group
/// transform). `index == 0` is the low end.
fn end_text_position(
    horizontal: bool,
    scale_x: f64,
    thickness: f64,
    length: f64,
    text_gap: f64,
    index: usize,
) -> (f64, f64) {
    if horizontal {
        (
            if index == 0 {
                -text_gap
            } else {
                length + text_gap
            },
            -thickness / 2.0,
        )
    } else {
        (
            scale_x * thickness / 2.0,
            if index == 0 {
                -length - text_gap
            } else {
                text_gap
            },
        )
    }
}

fn handle_size(map: &VisualMap, thickness: f64) -> f64 {
    match map.handle_size {
        Some(Length::Px(value)) => value,
        Some(Length::Percent(percent)) => thickness * percent / 100.0,
        None => thickness * 1.2,
    }
}

/// `getLayoutRect` horizontal branch with `positionElement`'s margin.
fn box_x(map: &VisualMap, viewport: Viewport, width: f64, padding: (f64, f64, f64, f64)) -> f64 {
    let (_, right, _, left) = padding;
    match map.left.unwrap_or(Position::Px(0.0)) {
        Position::Center => viewport.width / 2.0 - width / 2.0,
        Position::End => viewport.width - width - right,
        position => position.resolve(viewport.width) + left,
    }
}

/// `getLayoutRect` vertical branch; `top` wins, otherwise `bottom` (default 0).
fn box_y(map: &VisualMap, viewport: Viewport, height: f64, padding: (f64, f64, f64, f64)) -> f64 {
    let (top, _, bottom, _) = padding;
    if let Some(position) = map.top {
        return match position {
            Position::Center => viewport.height / 2.0 - height / 2.0,
            Position::End => viewport.height - height - bottom,
            position => position.resolve(viewport.height) + top,
        };
    }
    let offset = map
        .bottom
        .map(|bottom| bottom.resolve(viewport.height))
        .unwrap_or(0.0);
    viewport.height - offset - height - bottom
}

/// `util/format.ts#normalizeCssArray`: `(top, right, bottom, left)`.
fn normalize_padding(value: &Value) -> (f64, f64, f64, f64) {
    match value {
        Value::Number(number) => {
            let pad = number.as_f64().unwrap_or(DEFAULT_PADDING);
            (pad, pad, pad, pad)
        }
        Value::Array(values) => match values.as_slice() {
            [vertical, horizontal] => {
                let v = vertical.as_f64().unwrap_or(DEFAULT_PADDING);
                let h = horizontal.as_f64().unwrap_or(DEFAULT_PADDING);
                (v, h, v, h)
            }
            [top, right, bottom, left] => (
                top.as_f64().unwrap_or(DEFAULT_PADDING),
                right.as_f64().unwrap_or(DEFAULT_PADDING),
                bottom.as_f64().unwrap_or(DEFAULT_PADDING),
                left.as_f64().unwrap_or(DEFAULT_PADDING),
            ),
            [all] => {
                let pad = all.as_f64().unwrap_or(DEFAULT_PADDING);
                (pad, pad, pad, pad)
            }
            _ => (
                DEFAULT_PADDING,
                DEFAULT_PADDING,
                DEFAULT_PADDING,
                DEFAULT_PADDING,
            ),
        },
        _ => (
            DEFAULT_PADDING,
            DEFAULT_PADDING,
            DEFAULT_PADDING,
            DEFAULT_PADDING,
        ),
    }
}

/// Paint one continuous visualMap component.
#[allow(clippy::too_many_arguments)]
pub fn draw_visual_map(
    scene: &mut ChartScene,
    map: &VisualMap,
    ramp: &ColorRamp,
    viewport: Viewport,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    if map.show == Some(false) {
        return;
    }
    let layout = resolve_layout(map, ramp, viewport, theme, measurer);
    let (bar_x, bar_y, bar_width, bar_height) = layout.bar_rect();
    let radius = 3.0_f64.min(bar_width / 2.0).min(bar_height / 2.0);

    // Out-of-range bar (visible only when the selected range is narrowed; the
    // static snapshot keeps the full range, so it sits behind the gradient).
    let out_of_range = map
        .out_of_range
        .as_ref()
        .and_then(|range| range.color.as_ref())
        .and_then(|value| match value {
            Value::String(color) => Some(color.clone()),
            Value::Array(values) => values.first().and_then(Value::as_str).map(str::to_string),
            _ => None,
        })
        .unwrap_or_else(|| OUT_OF_RANGE.to_string());
    scene.push(SceneCommand::Path {
        d: rounded_rect_path(bar_x, bar_y, bar_width, bar_height, radius),
        fill: Some(out_of_range),
        fill_opacity: None,
        stroke: None,
        stroke_width: 0.0,
        stroke_dash: None,
    });

    // Gradient bar: 101 samples from `_makeColorGradient`.
    let stops = gradient_stops(ramp);
    let (x1, y1, x2, y2) = if layout.horizontal {
        (0.0, 0.0, 1.0, 0.0)
    } else {
        (0.0, 1.0, 0.0, 0.0)
    };
    scene.push(SceneCommand::GradientPath {
        d: rounded_rect_path(bar_x, bar_y, bar_width, bar_height, radius),
        gradient: LinearGradient {
            x1,
            y1,
            x2,
            y2,
            stops,
        },
        fill_opacity: None,
    });

    // `visualMap.text` end labels are always painted; handles are not.
    if let Some(texts) = &map.text {
        let text_gap = map.text_gap.unwrap_or(10.0);
        let color = map
            .text_style
            .as_ref()
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.text_color_secondary.clone());
        let font_size = map
            .text_style
            .as_ref()
            .and_then(|style| style.font_size)
            .unwrap_or(theme.font_size as f64);
        for index in 0..2 {
            let text = texts.get(1 - index).map(String::as_str).unwrap_or("");
            if text.is_empty() {
                continue;
            }
            let (local_x, local_y) = end_text_position(
                layout.horizontal,
                layout.scale_x,
                layout.thickness,
                layout.length,
                text_gap,
                index,
            );
            let anchor = if layout.horizontal {
                if index == 0 {
                    Anchor::End
                } else {
                    Anchor::Start
                }
            } else {
                Anchor::Middle
            };
            let baseline = if layout.horizontal {
                TextBaseline::Central
            } else if index == 0 {
                TextBaseline::Bottom
            } else {
                TextBaseline::Top
            };
            scene.push(SceneCommand::text(
                layout.x + local_x,
                layout.y + local_y,
                text.to_string(),
                color.clone(),
                font_size,
                anchor,
                baseline,
                0.0,
            ));
        }
    }

    // Handles at both ends of the full selected range.
    if map.calculable.unwrap_or(false) {
        let handle = handle_size(map, layout.thickness);
        let half_handle = handle / 2.0;
        let half_thickness = handle * HANDLE_ASPECT / 2.0;
        let precision = map.precision.unwrap_or(0.0).max(0.0) as usize;
        for (along, value) in [(0.0, ramp.min), (layout.length, ramp.max)] {
            let (cx, cy) = if layout.horizontal {
                (layout.x + along, layout.y - layout.thickness / 2.0)
            } else {
                (
                    layout.x + layout.scale_x * layout.thickness / 2.0,
                    layout.y - along,
                )
            };
            let (w, h) = if layout.horizontal {
                (half_thickness * 2.0, half_handle * 2.0)
            } else {
                (half_handle * 2.0, half_thickness * 2.0)
            };
            let fill = ramp.color(value);
            scene.push(SceneCommand::Path {
                d: rounded_rect_path(cx - w / 2.0, cy - h / 2.0, w, h, (w / 2.0).min(h / 2.0)),
                fill: Some(fill),
                fill_opacity: None,
                stroke: Some(theme.neutral_00.clone()),
                stroke_width: 2.0,
                stroke_dash: None,
            });

            // Handle label (`formatValueText`), always horizontal.
            let (label_x, label_y) = if layout.horizontal {
                (
                    layout.x + along,
                    layout.y - layout.scale_x * (layout.thickness / 2.0 + handle),
                )
            } else {
                (
                    layout.x + layout.scale_x * (layout.thickness / 2.0 + handle),
                    layout.y - along,
                )
            };
            let text = format_value(value, precision);
            let color = map
                .text_style
                .as_ref()
                .and_then(|style| style.color.clone())
                .unwrap_or_else(|| theme.text_color_secondary.clone());
            let font_size = map
                .text_style
                .as_ref()
                .and_then(|style| style.font_size)
                .unwrap_or(theme.font_size as f64);
            scene.push(SceneCommand::text(
                label_x,
                label_y,
                text,
                color,
                font_size,
                Anchor::Middle,
                TextBaseline::Central,
                0.0,
            ));
        }
    }
}

fn gradient_stops(ramp: &ColorRamp) -> Vec<(f64, String)> {
    let mut stops = Vec::with_capacity(101);
    for index in 0..=100 {
        let value = ramp.min + (ramp.max - ramp.min) * index as f64 / 100.0;
        stops.push((index as f64 / 100.0, ramp.color(value)));
    }
    stops
}

fn format_value(value: f64, precision: usize) -> String {
    if precision == 0 {
        return format!("{}", value.round() as i64);
    }
    format!("{value:.precision$}")
}

/// True when the map is the piecewise (category) form
/// (`component/visualMap/PiecewiseModel.ts`).
pub fn is_piecewise(map: &VisualMap) -> bool {
    map.map_type.as_deref() == Some("piecewise") || map.categories.is_some()
}

/// `visualMap.inRange.color` as an ordered list.
fn color_list(map: &VisualMap) -> Vec<String> {
    match map.in_range.as_ref().and_then(|range| range.color.as_ref()) {
        Some(Value::String(color)) => vec![color.clone()],
        Some(Value::Array(values)) => values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// `visualMap.outOfRange.color`, if the option names one.
fn out_of_range_color(map: &VisualMap) -> Option<String> {
    match map
        .out_of_range
        .as_ref()
        .and_then(|range| range.color.as_ref())
    {
        Some(Value::String(color)) => Some(color.clone()),
        Some(Value::Array(values)) => values.first().and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// Whether `visualMap.seriesIndex` selects this series (default: every one).
pub fn applies_to_series(map: &VisualMap, series_index: usize) -> bool {
    match map.series_index.as_ref() {
        None | Some(Value::Null) => true,
        Some(Value::Number(number)) => number.as_u64() == Some(series_index as u64),
        Some(Value::Array(values)) => values
            .iter()
            .any(|value| value.as_u64() == Some(series_index as u64)),
        _ => true,
    }
}

/// Category colour for one data item (`visualEncoding.ts` with a category
/// `dimension`). Returns the out-of-range colour when the label is not listed.
pub fn piecewise_color(map: &VisualMap, item: &DataItem) -> Option<String> {
    let categories = map.categories.as_ref()?;
    let dimension = map.dimension?;
    if dimension < 0.0 {
        return None;
    }
    let label = item.dimension_label(dimension as usize)?;
    let index = categories.iter().position(|category| *category == label);
    let colors = color_list(map);
    match index {
        Some(index) => colors
            .get(index)
            .cloned()
            .or_else(|| colors.first().cloned()),
        None => out_of_range_color(map),
    }
}

/// Paint the piecewise legend: one `roundRect` symbol plus a label per piece
/// (`component/visualMap/PiecewiseView.ts#doRender` and
/// `VisualMapView.ts#positionGroup`).
pub fn draw_piecewise_visual_map(
    scene: &mut ChartScene,
    map: &VisualMap,
    viewport: Viewport,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    if map.show == Some(false) {
        return;
    }
    let Some(categories) = map.categories.as_ref().filter(|list| !list.is_empty()) else {
        return;
    };
    let colors = color_list(map);
    if colors.is_empty() {
        return;
    }
    let item_width = map.item_width.unwrap_or(20.0);
    let item_height = map.item_height.unwrap_or(14.0);
    let text_gap = map.text_gap.unwrap_or(10.0);
    let item_gap = 10.0;
    let font_size = map
        .text_style
        .as_ref()
        .and_then(|style| style.font_size)
        .unwrap_or(theme.font_size as f64);
    let text_color = map
        .text_style
        .as_ref()
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.text_color_secondary.clone());
    let padding = map.padding.as_ref().map(normalize_padding).unwrap_or((
        DEFAULT_PADDING,
        DEFAULT_PADDING,
        DEFAULT_PADDING,
        DEFAULT_PADDING,
    ));
    let widths: Vec<f64> = categories
        .iter()
        .map(|category| measurer.measure(category, font_size).0)
        .collect();
    let total: f64 = widths
        .iter()
        .map(|width| item_width + text_gap + width)
        .sum::<f64>()
        + item_gap * categories.len().saturating_sub(1) as f64;

    let x0 = match map.left {
        Some(Position::Center) => (viewport.width - total) / 2.0,
        Some(position) => position.resolve(viewport.width) + padding.3,
        None => match map.right {
            Some(position) => viewport.width - position.resolve(viewport.width) - padding.1 - total,
            None => padding.3,
        },
    };
    let y0 = match map.top {
        Some(position) => position.resolve(viewport.height) + padding.0,
        None => match map.bottom {
            Some(position) => {
                viewport.height - position.resolve(viewport.height) - padding.2 - item_height
            }
            None => padding.0,
        },
    };

    let mut x = x0;
    for (index, category) in categories.iter().enumerate() {
        let color = colors
            .get(index)
            .cloned()
            .unwrap_or_else(|| colors[0].clone());
        scene.push(SceneCommand::Path {
            d: rounded_rect_path(x, y0, item_width, item_height, item_height / 4.0),
            fill: Some(color),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_dash: None,
        });
        scene.push(SceneCommand::text(
            x + item_width + text_gap,
            y0 + item_height / 2.0,
            category.clone(),
            text_color.clone(),
            font_size,
            Anchor::Start,
            TextBaseline::Central,
            0.0,
        ));
        x += item_width + text_gap + widths[index] + item_gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use echan_model::EChartsOption;

    fn option() -> EChartsOption {
        serde_json::from_str(
            r##"{
                "xAxis": { "type": "category", "data": ["a"] },
                "yAxis": { "type": "category", "data": ["b"] },
                "visualMap": {
                    "min": 0,
                    "max": 100,
                    "inRange": { "color": ["#e0f3f8", "#fee090", "#f46d43", "#a50026"] }
                },
                "series": [{ "type": "heatmap", "data": [[0, 0, 12]] }]
            }"##,
        )
        .expect("option must parse")
    }

    #[test]
    fn color_ramp_matches_zrender_fast_lerp() {
        // `graph_18.json` value 12 against the four-stop ramp: ECharts emits
        // `rgb(235,236,211)` for the first cell.
        let option = option();
        let map = option.visual_map.as_ref().unwrap().primary().unwrap();
        let ramp = ColorRamp::from_option(map, &option, "#5070dd");
        assert_eq!(ramp.color(0.0), "rgb(224,243,248)");
        assert_eq!(ramp.color(12.0), "rgb(235,236,211)");
        assert_eq!(ramp.color(100.0), "rgb(165,0,38)");
        assert_eq!(ramp.color(150.0), "rgb(165,0,38)");
    }

    #[test]
    fn color_ramp_falls_back_without_in_range_colors() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "xAxis": { "type": "category", "data": ["a"] },
                "yAxis": { "type": "category", "data": ["b"] },
                "visualMap": { "min": 0, "max": 100 },
                "series": [{ "type": "heatmap", "data": [[0, 0, 12]] }]
            }"##,
        )
        .expect("option must parse");
        let map = option.visual_map.as_ref().unwrap().primary().unwrap();
        let ramp = ColorRamp::from_option(map, &option, "#5070dd");
        assert_eq!(ramp.color(42.0), "#5070dd");
    }

    #[test]
    fn gradient_has_one_stop_per_percent() {
        let option = option();
        let map = option.visual_map.as_ref().unwrap().primary().unwrap();
        let ramp = ColorRamp::from_option(map, &option, "#5070dd");
        let stops = gradient_stops(&ramp);
        assert_eq!(stops.len(), 101);
        assert_eq!(stops[0].0, 0.0);
        assert_eq!(stops[100].0, 1.0);
    }
}
