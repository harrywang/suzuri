// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Parallel coordinates: component rectangle, per-dimension axes and series
//! polylines.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 sources:
//!
//! * component rectangle and defaults — `coord/parallel/ParallelModel.ts`
//!   (`left/top/right/bottom: 80/60`, `layout: 'horizontal'`) and
//!   `util/layout.ts#getLayoutRect`;
//! * axis placement — `coord/parallel/Parallel.ts#_layoutAxes`
//!   (`step = layoutLength / (axisCount - 1)`);
//! * scale extents — `Parallel.ts#_updateAxesFromSeries`
//!   (`unionExtentFromData` + `axisHelper.niceScaleExtent`);
//! * ticks, labels and names — `component/axis/AxisBuilder.ts` driven by
//!   `coord/axisDefault.ts` defaults merged with `parallelAxisDefault`;
//! * category bands — `coord/Axis.ts#getBandWidth`;
//! * series polylines and smoothing — `chart/parallel/ParallelView.ts`
//!   (`DEFAULT_SMOOTH = 0.3`) and zrender
//!   `graphic/helper/smoothBezier.ts`.
//!
//! Layout is painter-independent and never consults fixture identifiers
//! (ADR-0062 discipline).

use echan_model::{Axis, AxisType, DataItem, EChartsOption, Parallel, Position, ShowOrAuto, Theme};
use serde_json::Value;

use crate::layout::apply_formatter;
use crate::painter::{TextMeasurer, num};
use crate::scale::LinearScale;
use crate::scene::{Anchor, ChartScene, SceneCommand, TextBaseline, Viewport};
use crate::visual_map::{applies_to_series, is_piecewise, piecewise_color};

const DEFAULT_SMOOTH: f64 = 0.3;

/// A resolved parallel component rectangle in CSS pixels.
#[derive(Debug, Clone, Copy)]
struct Rect {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn right(self) -> f64 {
        self.left + self.width
    }

    fn bottom(self) -> f64 {
        self.top + self.height
    }
}

/// Whether the option describes a parallel chart.
pub fn uses_parallel(option: &EChartsOption) -> bool {
    option.parallel.is_some()
        && option
            .series
            .iter()
            .any(|series| series.kind() == "parallel")
}

fn resolve_rect(parallel: &Parallel, viewport: Viewport) -> Rect {
    let width_spec = parallel.width.map(|length| length.resolve(viewport.width));
    let height_spec = parallel
        .height
        .map(|length| length.resolve(viewport.height));
    let left = match parallel.left {
        Some(Position::Center) => {
            (viewport.width - width_spec.unwrap_or(viewport.width)).max(0.0) / 2.0
        }
        Some(position) => position.resolve(viewport.width),
        None => match (parallel.right, width_spec) {
            (Some(right), Some(width_spec)) => {
                (viewport.width - right.resolve(viewport.width) - width_spec).max(0.0)
            }
            _ => 80.0,
        },
    };
    let right = match parallel.right {
        Some(Position::Center) => {
            (viewport.width - width_spec.unwrap_or(viewport.width)).max(0.0) / 2.0
        }
        Some(position) => position.resolve(viewport.width),
        None => match (parallel.left, width_spec) {
            (Some(left), Some(width_spec)) => {
                (viewport.width - left.resolve(viewport.width) - width_spec).max(0.0)
            }
            _ => 80.0,
        },
    };
    let top = match parallel.top {
        Some(Position::Center) => {
            (viewport.height - height_spec.unwrap_or(viewport.height)).max(0.0) / 2.0
        }
        Some(position) => position.resolve(viewport.height),
        None => match (parallel.bottom, height_spec) {
            (Some(bottom), Some(height_spec)) => {
                (viewport.height - bottom.resolve(viewport.height) - height_spec).max(0.0)
            }
            _ => 60.0,
        },
    };
    let bottom = match parallel.bottom {
        Some(Position::Center) => {
            (viewport.height - height_spec.unwrap_or(viewport.height)).max(0.0) / 2.0
        }
        Some(position) => position.resolve(viewport.height),
        None => match (parallel.top, height_spec) {
            (Some(top), Some(height_spec)) => {
                (viewport.height - top.resolve(viewport.height) - height_spec).max(0.0)
            }
            _ => 60.0,
        },
    };
    let width = width_spec.unwrap_or((viewport.width - left - right).max(1.0));
    let height = height_spec.unwrap_or((viewport.height - top - bottom).max(1.0));
    Rect {
        left,
        top,
        width: width.max(1.0),
        height: height.max(1.0),
    }
}

fn show_or_auto(value: Option<ShowOrAuto>, default: bool) -> bool {
    match value {
        Some(ShowOrAuto::Bool(value)) => value,
        Some(ShowOrAuto::Auto) | None => default,
    }
}

/// One `parallelAxis` entry after `parallelAxisDefault` is merged in.
#[derive(Debug, Clone)]
struct ResolvedAxis {
    dim: usize,
    axis_type: AxisType,
    data: Vec<String>,
    min: Option<f64>,
    max: Option<f64>,
    scale: bool,
    split_number: f64,
    name: Option<String>,
    name_gap: f64,
    name_font_size: f64,
    name_color: Option<String>,
    show: bool,
    axis_line_show: bool,
    axis_line_color: Option<String>,
    axis_line_width: f64,
    tick_show: bool,
    tick_length: f64,
    tick_color: Option<String>,
    label_show: bool,
    label_color: Option<String>,
    label_font_size: f64,
    label_margin: f64,
    align_with_label: bool,
    label_formatter: Option<String>,
    split_show: bool,
    split_color: Option<String>,
    inverse: bool,
}

fn resolve_axis(index: usize, axis: &Axis, default: Option<&Axis>) -> ResolvedAxis {
    let axis_type = axis
        .axis_type
        .or(default.and_then(|axis| axis.axis_type))
        .unwrap_or(AxisType::Value);
    let data: Vec<String> = if !axis.data.is_empty() {
        axis.data
            .iter()
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect()
    } else {
        default
            .map(|axis| {
                axis.data
                    .iter()
                    .map(|value| match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let axis_line = axis
        .axis_line
        .as_ref()
        .or(default.and_then(|axis| axis.axis_line.as_ref()));
    let axis_tick = axis
        .axis_tick
        .as_ref()
        .or(default.and_then(|axis| axis.axis_tick.as_ref()));
    let axis_label = axis
        .axis_label
        .as_ref()
        .or(default.and_then(|axis| axis.axis_label.as_ref()));
    let split_line = axis
        .split_line
        .as_ref()
        .or(default.and_then(|axis| axis.split_line.as_ref()));
    let name_text = axis
        .name_text_style
        .as_ref()
        .or(default.and_then(|axis| axis.name_text_style.as_ref()));
    ResolvedAxis {
        dim: axis
            .dim
            .or(default.and_then(|axis| axis.dim))
            .unwrap_or(index as f64) as usize,
        axis_type,
        data,
        min: axis.min.or(default.and_then(|axis| axis.min)),
        max: axis.max.or(default.and_then(|axis| axis.max)),
        scale: axis
            .scale
            .or(default.and_then(|axis| axis.scale))
            .unwrap_or(false),
        split_number: axis
            .split_number
            .or(default.and_then(|axis| axis.split_number))
            .unwrap_or(5.0),
        name: axis
            .name
            .clone()
            .or_else(|| default.and_then(|axis| axis.name.clone())),
        name_gap: axis
            .name_gap
            .or(default.and_then(|axis| axis.name_gap))
            .unwrap_or(15.0),
        name_font_size: name_text.and_then(|style| style.font_size).unwrap_or(12.0),
        name_color: name_text.and_then(|style| style.color.clone()),
        show: axis
            .show
            .or(default.and_then(|axis| axis.show))
            .unwrap_or(true),
        axis_line_show: show_or_auto(axis_line.and_then(|line| line.show), true),
        axis_line_color: axis_line
            .and_then(|line| line.line_style.as_ref())
            .and_then(|style| style.color.clone()),
        axis_line_width: axis_line
            .and_then(|line| line.line_style.as_ref())
            .and_then(|style| style.width)
            .unwrap_or(1.0),
        tick_show: show_or_auto(axis_tick.and_then(|tick| tick.show), true),
        tick_length: axis_tick.and_then(|tick| tick.length).unwrap_or(5.0),
        tick_color: axis_tick
            .and_then(|tick| tick.line_style.as_ref())
            .and_then(|style| style.color.clone()),
        label_show: axis_label.and_then(|label| label.show).unwrap_or(true),
        label_color: axis_label.and_then(|label| label.color.clone()),
        label_font_size: axis_label.and_then(|label| label.font_size).unwrap_or(12.0),
        label_margin: axis_label.and_then(|label| label.margin).unwrap_or(8.0),
        align_with_label: axis_tick
            .and_then(|tick| tick.align_with_label)
            .unwrap_or(false),
        label_formatter: axis_label.and_then(|label| label.formatter.clone()),
        split_show: split_line.and_then(|split| split.show).unwrap_or(true),
        split_color: split_line
            .and_then(|split| split.line_style.as_ref())
            .and_then(|style| style.color.clone()),
        inverse: axis
            .inverse
            .or(default.and_then(|axis| axis.inverse))
            .unwrap_or(false),
    }
}

/// Resolved per-dimension scale.
enum AxisScale {
    Value(LinearScale),
    Category { categories: Vec<String> },
}

struct AxisLayout {
    x: f64,
    settings: ResolvedAxis,
    scale: AxisScale,
}

impl AxisLayout {
    /// Pixel y of one data item's value on this axis.
    fn y_for_item(&self, item: &DataItem, rect: Rect) -> Option<f64> {
        let y = match &self.scale {
            AxisScale::Value(scale) => {
                let value = item.numeric_at(self.settings.dim)?;
                if !value.is_finite() {
                    return None;
                }
                let normalized = scale.normalize(value);
                let normalized = if self.settings.inverse {
                    1.0 - normalized
                } else {
                    normalized
                };
                rect.bottom() - normalized * rect.height
            }
            AxisScale::Category { categories } => {
                let label = item.dimension_label(self.settings.dim)?;
                let index = categories.iter().position(|category| *category == label)?;
                let index = if self.settings.inverse {
                    categories.len().saturating_sub(1) - index
                } else {
                    index
                };
                let band = rect.height / categories.len().max(1) as f64;
                rect.bottom() - (index as f64 + 0.5) * band
            }
        };
        Some(y)
    }

    /// Tick mark positions (category boundaries by default, or the label
    /// centres when `axisTick.alignWithLabel` is set).
    fn tick_marks(&self, rect: Rect) -> Vec<f64> {
        match &self.scale {
            AxisScale::Value(_) => self.ticks(rect).into_iter().map(|(y, _)| y).collect(),
            AxisScale::Category { categories } => {
                let count = categories.len();
                let band = rect.height / count.max(1) as f64;
                if self.settings.align_with_label {
                    (0..count)
                        .map(|index| {
                            let index = if self.settings.inverse {
                                count.saturating_sub(1) - index
                            } else {
                                index
                            };
                            rect.bottom() - (index as f64 + 0.5) * band
                        })
                        .collect()
                } else {
                    (0..=count)
                        .map(|index| {
                            let index = if self.settings.inverse {
                                count - index
                            } else {
                                index
                            };
                            rect.bottom() - index as f64 * band
                        })
                        .collect()
                }
            }
        }
    }

    /// Tick positions and labels, bottom to top.
    fn ticks(&self, rect: Rect) -> Vec<(f64, String)> {
        match &self.scale {
            AxisScale::Value(scale) => scale
                .ticks
                .iter()
                .map(|value| {
                    let normalized = scale.normalize(*value);
                    let normalized = if self.settings.inverse {
                        1.0 - normalized
                    } else {
                        normalized
                    };
                    (
                        rect.bottom() - normalized * rect.height,
                        scale.label(*value),
                    )
                })
                .collect(),
            AxisScale::Category { categories } => {
                let band = rect.height / categories.len().max(1) as f64;
                categories
                    .iter()
                    .enumerate()
                    .map(|(index, label)| {
                        let index = if self.settings.inverse {
                            categories.len().saturating_sub(1) - index
                        } else {
                            index
                        };
                        (rect.bottom() - (index as f64 + 0.5) * band, label.clone())
                    })
                    .collect()
            }
        }
    }
}

/// Prepared parallel coordinate system.
pub struct ParallelLayout {
    rect: Rect,
    axes: Vec<AxisLayout>,
}

/// Build the coordinate system: rectangle, per-dimension scales and axes.
pub fn prepare(option: &EChartsOption, viewport: Viewport) -> Option<ParallelLayout> {
    let parallel = option.parallel.as_ref()?;
    let rect = resolve_rect(parallel, viewport);
    let defaults = parallel.parallel_axis_default.as_ref();
    let axes_spec = option.parallel_axes();
    let count = axes_spec.len();
    if count == 0 {
        return None;
    }

    let mut axes = Vec::with_capacity(count);
    for (index, axis) in axes_spec.iter().enumerate() {
        let settings = resolve_axis(index, axis, defaults);
        let x = if count > 1 {
            rect.left + rect.width * index as f64 / (count - 1) as f64
        } else {
            rect.left + rect.width / 2.0
        };
        let scale = match settings.axis_type {
            AxisType::Category => AxisScale::Category {
                categories: settings.data.clone(),
            },
            _ => {
                let mut min = f64::INFINITY;
                let mut max = f64::NEG_INFINITY;
                for series in option
                    .series
                    .iter()
                    .filter(|series| series.kind() == "parallel")
                {
                    if series.parallel_index.unwrap_or(0) != 0 {
                        continue;
                    }
                    for item in series.data.iter().flatten() {
                        if let Some(value) = item.numeric_at(settings.dim)
                            && value.is_finite()
                        {
                            min = min.min(value);
                            max = max.max(value);
                        }
                    }
                }
                if !min.is_finite() || !max.is_finite() {
                    min = 0.0;
                    max = 1.0;
                }
                AxisScale::Value(LinearScale::new(
                    min,
                    max,
                    settings.min,
                    settings.max,
                    settings.split_number,
                    !settings.scale,
                ))
            }
        };
        axes.push(AxisLayout { x, settings, scale });
    }

    Some(ParallelLayout { rect, axes })
}

/// Draw every `parallel` series' data as a smoothed polyline
/// (`ParallelView.ts#createLinePoints` and zrender `poly.ts#buildPath`).
pub fn draw_series(
    scene: &mut ChartScene,
    layout: &ParallelLayout,
    option: &EChartsOption,
    series: &echan_model::Series,
    theme: &Theme,
    series_index: usize,
) {
    let smooth = match series.smooth {
        Some(echan_model::Smooth::Bool(true)) => DEFAULT_SMOOTH,
        Some(echan_model::Smooth::Bool(false)) | None => 0.0,
        Some(echan_model::Smooth::Ratio(value)) => value,
    };
    let style = series.line_style.as_ref();
    let width = style.and_then(|style| style.width).unwrap_or(1.0);
    let opacity = style.and_then(|style| style.opacity);
    let fallback = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| {
            crate::layout::series_color(series, theme, series_index, option.color.as_deref())
        });
    let visual_map = option
        .visual_map
        .as_ref()
        .and_then(|maps| maps.primary())
        .filter(|map| is_piecewise(map) && applies_to_series(map, series_index));

    for item in series.data.iter().flatten() {
        let mut points: Vec<(f64, f64)> = Vec::new();
        for axis in &layout.axes {
            if let Some(y) = axis.y_for_item(item, layout.rect) {
                points.push((axis.x, y));
            }
        }
        if points.len() < 2 {
            continue;
        }
        let stroke = visual_map
            .and_then(|map| piecewise_color(map, item))
            .unwrap_or_else(|| fallback.clone());
        let d = smooth_path(&points, smooth);
        if d.is_empty() {
            continue;
        }
        scene.push(SceneCommand::PathStroke {
            d,
            fill: None,
            fill_opacity: None,
            stroke: Some(stroke),
            stroke_width: width,
            stroke_dash: None,
            stroke_opacity: opacity,
            stroke_linecap: None,
            stroke_linejoin: None,
        });
    }
}

/// Draw the parallel axes (line, name, ticks and labels).
pub fn draw_axes(
    scene: &mut ChartScene,
    layout: &ParallelLayout,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    let _ = measurer;
    let rect = layout.rect;
    for axis in &layout.axes {
        if axis.settings.split_show {
            let color = axis
                .settings
                .split_color
                .clone()
                .unwrap_or_else(|| theme.split_line.clone());
            for y in axis.tick_marks(rect) {
                scene.push(SceneCommand::PathStroke {
                    d: format!(
                        "M{} {}L{} {}",
                        num(rect.left),
                        num(y),
                        num(rect.right()),
                        num(y)
                    ),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(color.clone()),
                    stroke_width: 1.0,
                    stroke_dash: None,
                    stroke_opacity: None,
                    stroke_linecap: None,
                    stroke_linejoin: None,
                });
            }
        }
    }
    for axis in &layout.axes {
        let settings = &axis.settings;
        if !settings.show {
            continue;
        }
        if settings.axis_line_show {
            let color = settings
                .axis_line_color
                .clone()
                .unwrap_or_else(|| theme.axis_line.clone());
            let x = crisp(axis.x, settings.axis_line_width);
            scene.push(SceneCommand::PathStroke {
                d: format!(
                    "M{} {}L{} {}",
                    num(x),
                    num(rect.bottom()),
                    num(x),
                    num(rect.top)
                ),
                fill: None,
                fill_opacity: None,
                stroke: Some(color),
                stroke_width: settings.axis_line_width,
                stroke_dash: None,
                stroke_opacity: None,
                stroke_linecap: Some("round".to_string()),
                stroke_linejoin: None,
            });
        }
        if let Some(name) = settings.name.as_deref().filter(|name| !name.is_empty()) {
            let color = settings
                .name_color
                .clone()
                .or_else(|| settings.axis_line_color.clone())
                .unwrap_or_else(|| theme.axis_line.clone());
            scene.push(SceneCommand::text(
                axis.x,
                rect.top - settings.name_gap - settings.name_font_size / 2.0,
                name.to_string(),
                color,
                settings.name_font_size,
                Anchor::Middle,
                TextBaseline::Central,
                0.0,
            ));
        }
    }

    let tick_color = |settings: &ResolvedAxis| {
        settings
            .tick_color
            .clone()
            .unwrap_or_else(|| theme.axis_line.clone())
    };
    if layout.axes.iter().any(|axis| axis.settings.tick_show) {
        for axis in &layout.axes {
            let settings = &axis.settings;
            if !settings.show || !settings.tick_show {
                continue;
            }
            for y in axis.tick_marks(rect) {
                let y = crisp(y, 1.0);
                scene.push(SceneCommand::PathStroke {
                    d: format!(
                        "M{} {}L{} {}",
                        num(axis.x),
                        num(y),
                        num(axis.x + settings.tick_length),
                        num(y)
                    ),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(tick_color(settings)),
                    stroke_width: 1.0,
                    stroke_dash: None,
                    stroke_opacity: None,
                    stroke_linecap: None,
                    stroke_linejoin: None,
                });
            }
        }
    }

    for axis in &layout.axes {
        let settings = &axis.settings;
        if !settings.show || !settings.label_show {
            continue;
        }
        let color = settings
            .label_color
            .clone()
            .unwrap_or_else(|| theme.axis_label.clone());
        for (y, label) in axis.ticks(rect) {
            let text = match settings.label_formatter.as_deref() {
                Some(template) => apply_formatter(Some(template), &label, "", ""),
                None => label,
            };
            if text.is_empty() {
                continue;
            }
            scene.push(SceneCommand::text(
                axis.x + settings.label_margin,
                y,
                text,
                color.clone(),
                settings.label_font_size,
                Anchor::Start,
                TextBaseline::Central,
                0.0,
            ));
        }
    }
}

/// zrender `graphic/helper/smoothBezier.ts`.
fn smooth_path(points: &[(f64, f64)], smooth: f64) -> String {
    if points.len() < 2 {
        return String::new();
    }
    if smooth <= 0.0 {
        let mut d = format!("M{} {}", num(points[0].0), num(points[0].1));
        for point in &points[1..] {
            d.push_str(&format!("L{} {}", num(point.0), num(point.1)));
        }
        return d;
    }
    let mut control = Vec::with_capacity(points.len() * 2);
    for index in 0..points.len() {
        if index == 0 || index + 1 == points.len() {
            control.push(points[index]);
            continue;
        }
        let point = points[index];
        let previous = points[index - 1];
        let next = points[index + 1];
        let vx = (next.0 - previous.0) * smooth;
        let vy = (next.1 - previous.1) * smooth;
        let mut d0 = distance(point, previous);
        let mut d1 = distance(point, next);
        let sum = d0 + d1;
        if sum != 0.0 {
            d0 /= sum;
            d1 /= sum;
        }
        let v1 = (-vx * d0, -vy * d0);
        let v2 = (vx * d1, vy * d1);
        control.push((point.0 + v1.0, point.1 + v1.1));
        control.push((point.0 + v2.0, point.1 + v2.1));
    }
    let mut d = format!("M{} {}", num(points[0].0), num(points[0].1));
    for index in 0..points.len() - 1 {
        let cp1 = control[index * 2];
        let cp2 = control[index * 2 + 1];
        let point = points[index + 1];
        d.push_str(&format!(
            "C{} {} {} {} {} {}",
            num(cp1.0),
            num(cp1.1),
            num(cp2.0),
            num(cp2.1),
            num(point.0),
            num(point.1)
        ));
    }
    d
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// zrender `subPixelOptimize`: snap an axis-aligned coordinate onto a
/// half-pixel edge for odd stroke widths.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn option(json: &str) -> EChartsOption {
        serde_json::from_str(json).expect("option must parse")
    }

    #[test]
    fn detects_parallel_charts() {
        let option = option(r#"{"parallel":{},"series":[{"type":"parallel","data":[[1,2]]}]}"#);
        assert!(uses_parallel(&option));
    }

    #[test]
    fn rect_resolves_percent_layout() {
        let option = option(
            r#"{"parallel":{"left":"2%","bottom":"5%","width":"55%","height":"30%"},
                "parallelAxis":[{"dim":0},{"dim":1}],
                "series":[{"type":"parallel","data":[[0,0],[1,1]]}]}"#,
        );
        let layout = prepare(&option, Viewport::new(800.0, 500.0)).expect("parallel layout");
        assert_eq!(layout.rect.left, 16.0);
        assert_eq!(layout.rect.bottom(), 475.0);
        assert_eq!(layout.rect.width, 440.0);
        assert_eq!(layout.rect.height, 150.0);
    }

    #[test]
    fn axes_are_evenly_spaced_across_the_rect() {
        let option = option(
            r#"{"parallel":{"left":"2%","bottom":"5%","width":"55%","height":"30%"},
                "parallelAxis":[{"dim":0},{"dim":1},{"dim":2}],
                "series":[{"type":"parallel","data":[[0,0,0],[1,1,1]]}]}"#,
        );
        let layout = prepare(&option, Viewport::new(800.0, 500.0)).expect("parallel layout");
        assert_eq!(layout.axes[0].x, 16.0);
        assert_eq!(layout.axes[1].x, 236.0);
        assert_eq!(layout.axes[2].x, 456.0);
    }

    #[test]
    fn smooth_path_emits_cubic_segments() {
        let d = smooth_path(&[(0.0, 0.0), (10.0, 5.0), (20.0, 0.0)], 0.3);
        assert!(d.starts_with("M0 0C"), "unexpected path: {d}");
        assert_eq!(d.matches('C').count(), 2);
    }

    #[test]
    fn smooth_zero_emits_straight_segments() {
        let d = smooth_path(&[(0.0, 0.0), (10.0, 5.0)], 0.0);
        assert_eq!(d, "M0 0L10 5");
    }
}
