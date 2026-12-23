// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Gauge series layout.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 sources:
//!
//! * angles, pointer rotation, split lines, ticks, labels, title/detail and
//!   paint order — `chart/gauge/GaugeView.ts` and `chart/gauge/GaugeSeries.ts`;
//! * the built-in pointer polygon — `chart/gauge/PointerPath.ts`;
//! * `path://` icons — `util/symbol.ts#createSymbol`,
//!   `util/graphic.ts#makePath`/`centerGraphic`/`resizePath`, and
//!   `core/BoundingRect.ts#calculateTransform`;
//! * shadows — zrender `svg/graphic.ts` (`feDropShadow`).
//!
//! Angles use ECharts' convention: radians measured clockwise from the positive
//! x axis in a y-down coordinate system, so `point = (cx + r cos θ, cy + r sin θ)`.

use std::cmp::Ordering;

use echan_model::{
    DataItem, EChartsOption, GaugeDetail, GaugeTitle, Length, Radius, Series, ShadowStyle, Theme,
};
use serde_json::Value;

use crate::painter::TextMeasurer;
use crate::pie::{PieGeometry, SectorLayout, normalize_arc_angles, sector_path};
use crate::scene::{Anchor, SceneCommand, Shadow, TextBaseline, Viewport};

const PI: f64 = std::f64::consts::PI;
const RADIAN: f64 = PI / 180.0;

/// Resolved gauge centre and radius (`GaugeView.ts#parsePosition`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GaugePosition {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
}

/// Resolve the gauge circle.
pub fn resolve_position(series: &Series, viewport: Viewport) -> GaugePosition {
    let size = viewport.width.min(viewport.height);
    let center = series
        .center
        .unwrap_or([Length::Percent(50.0), Length::Percent(50.0)]);
    let radius = match &series.radius {
        Some(Radius::One(length)) => *length,
        Some(Radius::Pair(values)) => values.first().copied().unwrap_or(Length::Percent(75.0)),
        None => Length::Percent(75.0),
    };
    GaugePosition {
        cx: center[0].resolve(viewport.width),
        cy: center[1].resolve(viewport.height),
        r: radius.resolve(size / 2.0),
    }
}

/// Build every command for one gauge series, tagged with the zrender `z2` used
/// to order the final scene (`GaugeView.ts`).
pub fn gauge_commands(
    series: &Series,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) -> Vec<(f64, SceneCommand)> {
    let mut out = Vec::new();
    let pos = resolve_position(series, viewport);
    if !pos.r.is_finite() || pos.r <= 0.0 {
        return out;
    }

    let clockwise = series.clockwise.unwrap_or(true);
    let start_deg = series.start_angle.unwrap_or(225.0);
    let end_deg = match &series.end_angle {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(-45.0),
        Some(Value::String(text)) => text.parse::<f64>().unwrap_or(-45.0),
        _ => -45.0,
    };
    let mut angles = [-start_deg * RADIAN, -end_deg * RADIAN];
    normalize_arc_angles(&mut angles, !clockwise);
    let (start_angle, end_angle) = (angles[0], angles[1]);
    let span = end_angle - start_angle;

    let min = series.min.unwrap_or(0.0);
    let max = series.max.unwrap_or(100.0);
    let split_number = series.split_number.unwrap_or(10.0).max(1.0);

    let axis_line = series.gauge_axis_line.as_ref();
    let axis_style = axis_line.and_then(|axis| axis.line_style.as_ref());
    let axis_width = axis_style.and_then(|style| style.width).unwrap_or(10.0);
    let color_stops: Vec<(f64, String)> = axis_style
        .and_then(|style| style.color.clone())
        .filter(|stops| !stops.is_empty())
        .unwrap_or_else(|| vec![(1.0, theme.neutral_10.clone())]);
    let axis_shadow = axis_style.and_then(|style| shadow_from(&style.shadow));

    let get_color = |percent: f64| -> String {
        let Some(first) = color_stops.first() else {
            return String::new();
        };
        if percent <= 0.0 {
            return first.1.clone();
        }
        for (index, (stop, color)) in color_stops.iter().enumerate() {
            let lower = if index == 0 {
                0.0
            } else {
                color_stops[index - 1].0
            };
            if *stop >= percent && lower < percent {
                return color.clone();
            }
        }
        color_stops
            .last()
            .map(|(_, color)| color.clone())
            .unwrap_or_default()
    };

    // Axis line: a set of sector stops (`GaugeView.ts#_renderMain`).
    if axis_line.and_then(|axis| axis.show).unwrap_or(true) {
        let mut sectors = Vec::new();
        let mut previous = start_angle;
        for (stop, color) in &color_stops {
            let percent = stop.clamp(0.0, 1.0);
            let stop_end = start_angle + span * percent;
            let sector = SectorLayout {
                index: 0,
                value: None,
                angle: stop_end - previous,
                start: previous,
                end: stop_end,
                r0: pos.r - axis_width,
                r: pos.r,
            };
            let d = sector_path(&geometry(pos), &sector, clockwise, [0.0; 4]);
            let (fill, fill_opacity) = paint_color(Some(color));
            sectors.push((
                0.0,
                SceneCommand::PathStyled {
                    d,
                    fill,
                    fill_opacity,
                    stroke: None,
                    stroke_width: 0.0,
                    stroke_dash: None,
                    transform: None,
                    shadow: axis_shadow.clone(),
                },
            ));
            previous = stop_end;
        }
        sectors.reverse();
        out.extend(sectors);
    }

    render_ticks(
        &mut out,
        series,
        &pos,
        start_angle,
        span,
        split_number,
        min,
        max,
        axis_width,
        &get_color,
        theme,
    );

    render_title_and_detail(&mut out, series, theme, &pos, measurer);
    render_anchor(&mut out, series, theme, &pos);
    render_pointers(
        &mut out,
        series,
        option,
        theme,
        &pos,
        min,
        max,
        start_angle,
        end_angle,
    );
    render_progress(
        &mut out,
        series,
        option,
        theme,
        &pos,
        min,
        max,
        start_angle,
        end_angle,
        axis_width,
    );

    out
}

/// Sort gauge commands by `z2` (stable, so equal values keep insertion order).
pub fn sort_commands(commands: &mut [(f64, SceneCommand)]) {
    commands.sort_by(|left, right| left.0.partial_cmp(&right.0).unwrap_or(Ordering::Equal));
}

#[allow(clippy::too_many_arguments)]
fn render_ticks(
    out: &mut Vec<(f64, SceneCommand)>,
    series: &Series,
    pos: &GaugePosition,
    start_angle: f64,
    span: f64,
    split_number: f64,
    min: f64,
    max: f64,
    axis_width: f64,
    get_color: &dyn Fn(f64) -> String,
    theme: &Theme,
) {
    let split_line = series.gauge_split_line.as_ref();
    let split_style = split_line.and_then(|split| split.line_style.as_ref());
    let show_split = split_line.and_then(|split| split.show).unwrap_or(true);
    let split_len = parse_percent(
        split_line.and_then(|split| split.length.as_ref()),
        pos.r,
        10.0,
    );
    let split_distance = split_line.and_then(|split| split.distance).unwrap_or(10.0);
    let split_color = split_style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.axis_label.clone());
    let split_width = split_style.and_then(|style| style.width).unwrap_or(3.0);
    let split_dash = split_style
        .and_then(|style| style.line_type)
        .and_then(dash_pattern);
    let split_shadow = split_style.and_then(|style| shadow_from(&style.shadow));

    let tick = series.gauge_axis_tick.as_ref();
    let tick_style = tick.and_then(|tick| tick.line_style.as_ref());
    let show_tick = tick.and_then(|tick| tick.show).unwrap_or(true);
    let sub_split = tick
        .and_then(|tick| tick.split_number)
        .unwrap_or(5.0)
        .max(1.0);
    let tick_len = parse_percent(tick.and_then(|tick| tick.length.as_ref()), pos.r, 6.0);
    let tick_distance = tick.and_then(|tick| tick.distance).unwrap_or(10.0);
    let tick_color = tick_style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.axis_tick_minor.clone());
    let tick_width = tick_style.and_then(|style| style.width).unwrap_or(1.0);
    let tick_dash = tick_style
        .and_then(|style| style.line_type)
        .and_then(dash_pattern);
    let tick_shadow = tick_style.and_then(|style| shadow_from(&style.shadow));

    let label = series.gauge_axis_label.as_ref();
    let show_label = label.and_then(|label| label.show).unwrap_or(true);
    let label_distance = label.and_then(|label| label.distance).unwrap_or(15.0);
    let label_color = label
        .and_then(|label| label.color.clone())
        .unwrap_or_else(|| theme.axis_label.clone());
    let label_font = label.and_then(|label| label.font_size).unwrap_or(12.0);
    let label_formatter = label.and_then(|label| label.formatter.as_deref());
    let label_rotate = label.and_then(|label| label.rotate.as_ref());

    let step = span / split_number;
    let sub_step = step / sub_split;
    let split_distance_total = if split_distance != 0.0 {
        split_distance + axis_width
    } else {
        axis_width
    };
    let tick_distance_total = if tick_distance != 0.0 {
        tick_distance + axis_width
    } else {
        axis_width
    };
    let label_distance_total = label_distance + split_distance;
    let split_count = split_number as usize;

    for index in 0..=split_count {
        let angle = start_angle + index as f64 * step;
        let unit_x = angle.cos();
        let unit_y = angle.sin();

        if show_split {
            let x1 = unit_x * (pos.r - split_distance_total) + pos.cx;
            let y1 = unit_y * (pos.r - split_distance_total) + pos.cy;
            let x2 = unit_x * (pos.r - split_len - split_distance_total) + pos.cx;
            let y2 = unit_y * (pos.r - split_len - split_distance_total) + pos.cy;
            let stroke = if split_color == "auto" {
                get_color(index as f64 / split_number)
            } else {
                split_color.clone()
            };
            out.push((
                0.0,
                SceneCommand::PathStyled {
                    d: format!("M{} {}L{} {}", n(x1), n(y1), n(x2), n(y2)),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(stroke),
                    stroke_width: split_width,
                    stroke_dash: split_dash.clone(),
                    transform: None,
                    shadow: split_shadow.clone(),
                },
            ));
        }

        if show_label {
            let radius = pos.r - split_len - label_distance_total;
            let text_x = unit_x * radius + pos.cx;
            let text_y = unit_y * radius + pos.cy;
            let value = round_value(index as f64 / split_number * (max - min) + min);
            let text = format_label(&js_number(value), label_formatter, "", "");
            let rotate = label_rotation(label_rotate, angle);
            let (mut x, mut y, anchor, baseline, rotate_deg) = if rotate == 0.0 {
                let anchor = if unit_x < -0.4 {
                    Anchor::Start
                } else if unit_x > 0.4 {
                    Anchor::End
                } else {
                    Anchor::Middle
                };
                let mut y = text_y;
                // zrender `adjustTextY`: the SSR line height is the wide-char
                // advance, i.e. one em (`core/text.ts#getLineHeight`).
                if unit_y < -0.8 {
                    y += label_font / 2.0;
                } else if unit_y > 0.8 {
                    y -= label_font / 2.0;
                }
                (text_x, y, anchor, TextBaseline::Central, 0.0)
            } else {
                (
                    text_x,
                    text_y,
                    Anchor::Middle,
                    TextBaseline::Central,
                    -rotate / RADIAN,
                )
            };
            if !x.is_finite() {
                x = pos.cx;
            }
            if !y.is_finite() {
                y = pos.cy;
            }
            out.push((
                0.0,
                SceneCommand::Text {
                    x,
                    y,
                    text,
                    fill: label_color.clone(),
                    fill_opacity: None,
                    stroke: None,
                    stroke_width: 0.0,
                    stroke_opacity: None,
                    font_size: label_font,
                    font_weight: None,
                    anchor,
                    baseline,
                    rotate: rotate_deg,
                },
            ));
        }

        if show_tick && index < split_count {
            for sub in 0..=sub_split as usize {
                let sub_angle = angle + sub as f64 * sub_step;
                let unit_x = sub_angle.cos();
                let unit_y = sub_angle.sin();
                let x1 = unit_x * (pos.r - tick_distance_total) + pos.cx;
                let y1 = unit_y * (pos.r - tick_distance_total) + pos.cy;
                let x2 = unit_x * (pos.r - tick_len - tick_distance_total) + pos.cx;
                let y2 = unit_y * (pos.r - tick_len - tick_distance_total) + pos.cy;
                let stroke = if tick_color == "auto" {
                    get_color((index as f64 + sub as f64 / sub_split) / split_number)
                } else {
                    tick_color.clone()
                };
                out.push((
                    0.0,
                    SceneCommand::PathStyled {
                        d: format!("M{} {}L{} {}", n(x1), n(y1), n(x2), n(y2)),
                        fill: None,
                        fill_opacity: None,
                        stroke: Some(stroke),
                        stroke_width: tick_width,
                        stroke_dash: tick_dash.clone(),
                        transform: None,
                        shadow: tick_shadow.clone(),
                    },
                ));
            }
        }
    }
}

fn render_title_and_detail(
    out: &mut Vec<(f64, SceneCommand)>,
    series: &Series,
    theme: &Theme,
    pos: &GaugePosition,
    measurer: &dyn TextMeasurer,
) {
    let show_pointer_above = series
        .pointer
        .as_ref()
        .and_then(|pointer| pointer.show_above)
        .unwrap_or(true);
    let content_z2 = if show_pointer_above { 0.0 } else { 2.0 };

    for item in &series.data {
        let Some(item) = item.as_ref() else {
            continue;
        };
        let value = item.value().unwrap_or(f64::NAN);
        let data_name = item.name().unwrap_or("");

        let title = series.gauge_title.clone().unwrap_or_default();
        if title.show.unwrap_or(true) && !data_name.is_empty() {
            let offset = title
                .offset_center
                .clone()
                .unwrap_or([Value::from(0.0), Value::from("20%")]);
            let x = pos.cx + parse_percent(Some(&offset[0]), pos.r, 0.0);
            let y = pos.cy + parse_percent(Some(&offset[1]), pos.r, 0.0);
            out.push((
                content_z2,
                text_command(&title, data_name, x, y, theme.text_color_secondary.clone()),
            ));
        }

        let detail = series.gauge_detail.clone().unwrap_or_default();
        if detail.show.unwrap_or(true) {
            let offset = detail
                .offset_center
                .clone()
                .unwrap_or([Value::from(0.0), Value::from("40%")]);
            let x = pos.cx + parse_percent(Some(&offset[0]), pos.r, 0.0);
            let y = pos.cy + parse_percent(Some(&offset[1]), pos.r, 0.0);
            let text = format_label(
                &js_number(value),
                detail.formatter.as_deref(),
                series.name.as_deref().unwrap_or(""),
                data_name,
            );

            if let Some(rect) = detail_background(&detail, &text, x, y, pos.r, measurer) {
                out.push((content_z2, rect));
            }

            out.push((content_z2, detail_text(&detail, text, x, y, theme)));
        }
    }
}

fn render_anchor(
    out: &mut Vec<(f64, SceneCommand)>,
    series: &Series,
    theme: &Theme,
    pos: &GaugePosition,
) {
    let anchor = series.anchor.clone().unwrap_or_default();
    if !anchor.show.unwrap_or(false) {
        return;
    }
    let size = anchor.size.unwrap_or(6.0);
    let icon = anchor.icon.as_deref().unwrap_or("circle");
    let offset = anchor
        .offset_center
        .clone()
        .unwrap_or([Value::from(0.0), Value::from(0.0)]);
    let keep_aspect = anchor.keep_aspect.unwrap_or(false);
    let x = pos.cx - size / 2.0 + parse_percent(Some(&offset[0]), pos.r, 0.0);
    let y = pos.cy - size / 2.0 + parse_percent(Some(&offset[1]), pos.r, 0.0);
    let style = anchor.item_style.as_ref();
    let fill = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.neutral_00.clone());
    let border = style
        .and_then(|style| style.border_color.clone())
        .unwrap_or_else(|| theme.palette.first().cloned().unwrap_or_default());
    let border_width = style.and_then(|style| style.border_width).unwrap_or(0.0);
    let opacity = style.and_then(|style| style.opacity);
    let shadow = style.and_then(|style| shadow_from(&style.shadow));
    let z2 = if anchor.show_above.unwrap_or(false) {
        1.0
    } else {
        0.0
    };

    if icon == "circle" {
        out.push((
            z2,
            SceneCommand::PathStyled {
                d: circle_path(x + size / 2.0, y + size / 2.0, size / 2.0),
                fill: Some(fill),
                fill_opacity: opacity,
                stroke: Some(border),
                stroke_width: border_width,
                stroke_dash: None,
                transform: None,
                shadow,
            },
        ));
    } else if let Some(path) = icon.strip_prefix("path://")
        && let Some(d) = transform_icon_path(path, x, y, size, size, keep_aspect)
    {
        out.push((
            z2,
            SceneCommand::PathStyled {
                d,
                fill: Some(fill),
                fill_opacity: opacity,
                stroke: Some(border),
                stroke_width: border_width,
                stroke_dash: None,
                transform: None,
                shadow,
            },
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_pointers(
    out: &mut Vec<(f64, SceneCommand)>,
    series: &Series,
    option: &EChartsOption,
    theme: &Theme,
    pos: &GaugePosition,
    min: f64,
    max: f64,
    start_angle: f64,
    end_angle: f64,
) {
    let pointer = series.pointer.clone().unwrap_or_default();
    if !pointer.show.unwrap_or(true) {
        return;
    }
    let width = pointer.width.unwrap_or(6.0);
    let length = parse_percent(pointer.length.as_ref(), pos.r, pos.r * 0.6);
    let offset = pointer
        .offset_center
        .clone()
        .unwrap_or([Value::from(0.0), Value::from(0.0)]);
    let offset_x = parse_percent(Some(&offset[0]), pos.r, 0.0);
    let offset_y = parse_percent(Some(&offset[1]), pos.r, 0.0);
    let keep_aspect = pointer.keep_aspect.unwrap_or(false);
    let style = pointer.item_style.as_ref();
    let shadow = style.and_then(|style| shadow_from(&style.shadow));
    let opacity = style.and_then(|style| style.opacity);

    for (index, item) in series.data.iter().enumerate() {
        let value = item.as_ref().and_then(DataItem::value).unwrap_or(f64::NAN);
        let angle = if value.is_nan() {
            start_angle
        } else {
            linear_map(value, [min, max], [start_angle, end_angle], true)
        };
        let rotation = -(angle + PI / 2.0);
        let transform = [
            rotation.cos(),
            -rotation.sin(),
            rotation.sin(),
            rotation.cos(),
            pos.cx,
            pos.cy,
        ];
        let fill = style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| data_fill(option, theme, series, index));
        let d = match pointer
            .icon
            .as_deref()
            .and_then(|icon| icon.strip_prefix("path://"))
        {
            Some(path) => transform_icon_path(
                path,
                offset_x - width / 2.0,
                offset_y - length,
                width,
                length,
                keep_aspect,
            )
            .unwrap_or_default(),
            None => built_in_pointer(offset_x, offset_y, width, length),
        };
        if d.is_empty() {
            continue;
        }
        out.push((
            0.0,
            SceneCommand::PathStyled {
                d,
                fill: Some(fill),
                fill_opacity: opacity,
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
                transform: Some(transform),
                shadow: shadow.clone(),
            },
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_progress(
    out: &mut Vec<(f64, SceneCommand)>,
    series: &Series,
    option: &EChartsOption,
    theme: &Theme,
    pos: &GaugePosition,
    min: f64,
    max: f64,
    start_angle: f64,
    end_angle: f64,
    axis_width: f64,
) {
    let Some(progress) = series.progress.as_ref() else {
        return;
    };
    if !progress.show.unwrap_or(false) {
        return;
    }
    let overlap = progress.overlap.unwrap_or(true);
    let clip = progress.clip.unwrap_or(true);
    let progress_width = progress.width.unwrap_or(10.0);
    let style = progress.item_style.as_ref();
    let shadow = style.and_then(|style| shadow_from(&style.shadow));
    let opacity = style.and_then(|style| style.opacity);
    let count = series.data.len().max(1) as f64;

    for (index, item) in series.data.iter().enumerate() {
        let value = item.as_ref().and_then(DataItem::value).unwrap_or(f64::NAN);
        let stop = if value.is_nan() {
            start_angle
        } else {
            linear_map(value, [min, max], [start_angle, end_angle], clip)
        };
        let (r0, r) = if overlap {
            (pos.r - progress_width, pos.r)
        } else {
            let width = axis_width / count;
            (
                pos.r - (index as f64 + 1.0) * width,
                pos.r - index as f64 * width,
            )
        };
        let sector = SectorLayout {
            index,
            value: Some(value),
            angle: stop - start_angle,
            start: start_angle,
            end: stop,
            r0,
            r,
        };
        let d = sector_path(
            &geometry(*pos),
            &sector,
            series.clockwise.unwrap_or(true),
            [0.0; 4],
        );
        let fill = style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| data_fill(option, theme, series, index));
        let z2 = if overlap {
            linear_map(value, [min, max], [100.0, 0.0], true)
        } else {
            0.0
        };
        out.push((
            z2,
            SceneCommand::PathStyled {
                d,
                fill: Some(fill),
                fill_opacity: opacity,
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
                transform: None,
                shadow: shadow.clone(),
            },
        ));
    }
}

fn text_command(
    title: &GaugeTitle,
    text: &str,
    x: f64,
    y: f64,
    default_color: String,
) -> SceneCommand {
    SceneCommand::Text {
        x,
        y,
        text: text.to_string(),
        fill: title.color.clone().unwrap_or(default_color),
        fill_opacity: None,
        stroke: None,
        stroke_width: 0.0,
        stroke_opacity: None,
        font_size: title.font_size.unwrap_or(16.0),
        font_weight: title.font_weight.clone(),
        anchor: Anchor::Middle,
        baseline: TextBaseline::Central,
        rotate: 0.0,
    }
}

fn detail_text(detail: &GaugeDetail, text: String, x: f64, y: f64, theme: &Theme) -> SceneCommand {
    SceneCommand::Text {
        x,
        y,
        text,
        fill: detail
            .color
            .clone()
            .unwrap_or_else(|| theme.text_color.clone()),
        fill_opacity: None,
        stroke: None,
        stroke_width: 0.0,
        stroke_opacity: None,
        font_size: detail.font_size.unwrap_or(30.0),
        font_weight: detail
            .font_weight
            .clone()
            .or_else(|| Some("bold".to_string())),
        anchor: Anchor::Middle,
        baseline: TextBaseline::Central,
        rotate: 0.0,
    }
}

fn detail_background(
    detail: &GaugeDetail,
    text: &str,
    x: f64,
    y: f64,
    radius: f64,
    measurer: &dyn TextMeasurer,
) -> Option<SceneCommand> {
    let background = detail.background_color.as_deref().unwrap_or("transparent");
    let (fill, fill_opacity) = if background.trim().eq_ignore_ascii_case("transparent") {
        (Some("rgb(0,0,0)".to_string()), Some(0.0))
    } else {
        paint_color(Some(background))
    };
    fill.as_ref()?;
    let font = detail.font_size.unwrap_or(30.0);
    let line_height = detail.line_height.unwrap_or(30.0);
    let measured = measurer.measure(text, font).0;
    let box_width = detail
        .width
        .as_ref()
        .map(|width| parse_percent(Some(width), radius, measured))
        .filter(|width| width.is_finite())
        .unwrap_or(100.0);
    let box_height = detail
        .height
        .as_ref()
        .map(|height| parse_percent(Some(height), radius, line_height))
        .filter(|height| height.is_finite())
        .unwrap_or(line_height);
    let (top, right, bottom, left) = parse_padding(detail.padding.as_ref());
    let width = box_width + left + right;
    let height = box_height + top + bottom;
    let stroke = detail.border_color.clone();
    let stroke_width = detail.border_width.unwrap_or(0.0);
    let left = x - width / 2.0;
    let top = y - height / 2.0;
    Some(SceneCommand::PathStyled {
        d: format!(
            "M{} {}l{} 0l0 {}l-{} 0Z",
            n(left),
            n(top),
            n(width),
            n(height),
            n(width)
        ),
        fill,
        fill_opacity,
        stroke,
        stroke_width,
        stroke_dash: None,
        transform: None,
        shadow: None,
    })
}

/// zrender's SSR full-circle path (`svg/SVGPathRebuilder.ts`): one arc of
/// `2π - 0.1` radians plus a closing arc, because a single arc whose start and
/// end coincide draws nothing.
fn circle_path(cx: f64, cy: f64, radius: f64) -> String {
    let delta = std::f64::consts::TAU - 0.1;
    let x0 = cx + radius;
    let x1 = cx + radius * delta.cos();
    let y1 = cy + radius * delta.sin();
    format!(
        "M{} {}A{} {} 0 1 1 {} {}A{} {} 0 0 1 {} {}",
        n(x0),
        n(cy),
        n(radius),
        n(radius),
        n(x1),
        n(y1),
        n(radius),
        n(radius),
        n(x0),
        n(cy)
    )
}

fn data_fill(option: &EChartsOption, theme: &Theme, series: &Series, index: usize) -> String {
    if let Some(color) = series
        .data
        .get(index)
        .and_then(|item| item.as_ref())
        .and_then(DataItem::color)
    {
        return color;
    }
    if let Some(color) = series
        .item_style
        .as_ref()
        .and_then(|style| style.color.clone())
    {
        return color;
    }
    option
        .color
        .as_ref()
        .filter(|palette| !palette.is_empty())
        .map(|palette| palette[index % palette.len()].clone())
        .unwrap_or_else(|| theme.series_color(index).to_string())
}

fn geometry(pos: GaugePosition) -> PieGeometry {
    PieGeometry {
        cx: pos.cx,
        cy: pos.cy,
        r0: 0.0,
        r: pos.r,
        view_left: 0.0,
        view_top: 0.0,
        view_width: 0.0,
        view_height: 0.0,
    }
}

fn built_in_pointer(offset_x: f64, offset_y: f64, width: f64, r: f64) -> String {
    let factor = if width >= r / 3.0 { 1.0 } else { 2.0 };
    let angle = -PI / 2.0;
    let x = offset_x - angle.cos() * width * factor;
    let y = offset_y - angle.sin() * width * factor;
    let side = angle - PI / 2.0;
    let p1 = (offset_x + side.cos() * width, offset_y + side.sin() * width);
    let p2 = (offset_x + angle.cos() * r, offset_y + angle.sin() * r);
    let p3 = (offset_x - side.cos() * width, offset_y - side.sin() * width);
    format!(
        "M{} {}L{} {}L{} {}L{} {}L{} {}",
        n(x),
        n(y),
        n(p1.0),
        n(p1.1),
        n(p2.0),
        n(p2.1),
        n(p3.0),
        n(p3.1),
        n(x),
        n(y)
    )
}

fn label_rotation(rotate: Option<&Value>, angle: f64) -> f64 {
    match rotate {
        Some(Value::String(kind)) if kind == "radial" => {
            let mut rotation = -angle + 2.0 * PI;
            if rotation > PI / 2.0 {
                rotation += PI;
            }
            rotation
        }
        Some(Value::String(kind)) if kind == "tangential" => -angle - PI / 2.0,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) * RADIAN,
        _ => 0.0,
    }
}

/// `util/number.ts#linearMap`.
fn linear_map(value: f64, domain: [f64; 2], range: [f64; 2], clamp: bool) -> f64 {
    let d0 = domain[0];
    let d1 = domain[1];
    let r0 = range[0];
    let r1 = range[1];
    let sub_domain = d1 - d0;
    let sub_range = r1 - r0;
    if sub_domain == 0.0 {
        return if sub_range == 0.0 {
            r0
        } else {
            (r0 + r1) / 2.0
        };
    }
    if clamp {
        if d0 > d1 {
            if value <= d0 {
                return r0;
            } else if value >= d1 {
                return r1;
            }
        } else if value <= d0 {
            return r0;
        } else if value >= d1 {
            return r1;
        }
    } else {
        if value == d0 {
            return r0;
        }
        if value == d1 {
            return r1;
        }
    }
    (value - d0) / sub_domain * sub_range + r0
}

/// `util/number.ts#round` at precision 10.
fn round_value(value: f64) -> f64 {
    (value * 1e10).round() / 1e10
}

/// JavaScript's `number + ''` for the values ECharts formats here.
fn js_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if !value.is_finite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let rounded = round_value(value);
    if rounded == 0.0 {
        return "0".to_string();
    }
    format!("{rounded}")
}

fn format_label(
    value_text: &str,
    formatter: Option<&str>,
    series_name: &str,
    data_name: &str,
) -> String {
    let Some(formatter) = formatter else {
        return value_text.to_string();
    };
    if looks_like_javascript(formatter) {
        return value_text.to_string();
    }
    let mut out = String::new();
    let mut chars = formatter.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '{' {
            out.push(character);
            continue;
        }
        let mut token = String::new();
        let mut closed = false;
        for next in chars.by_ref() {
            if next == '}' {
                closed = true;
                break;
            }
            token.push(next);
        }
        if !closed {
            return value_text.to_string();
        }
        match token.as_str() {
            "value" | "c" => out.push_str(value_text),
            "a" => out.push_str(series_name),
            "b" => out.push_str(data_name),
            "d" => out.push_str(""),
            other => {
                out.push('{');
                out.push_str(other);
                out.push('}');
            }
        }
    }
    out
}

fn looks_like_javascript(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("function")
        || trimmed.starts_with("async function")
        || trimmed.contains("=>")
}

fn parse_percent(value: Option<&Value>, total: f64, default: f64) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(default),
        Some(Value::String(text)) => {
            let text = text.trim();
            if let Some(percent) = text.strip_suffix('%') {
                percent
                    .trim()
                    .parse::<f64>()
                    .map(|value| value / 100.0 * total)
                    .unwrap_or(default)
            } else {
                text.parse::<f64>().unwrap_or(default)
            }
        }
        _ => default,
    }
}

fn parse_padding(value: Option<&Value>) -> (f64, f64, f64, f64) {
    match value {
        Some(Value::Number(number)) => {
            let pad = number.as_f64().unwrap_or(0.0);
            (pad, pad, pad, pad)
        }
        Some(Value::Array(values)) => match values.as_slice() {
            [vertical, horizontal] => {
                let v = vertical.as_f64().unwrap_or(0.0);
                let h = horizontal.as_f64().unwrap_or(0.0);
                (v, h, v, h)
            }
            [top, right, bottom, left] => (
                top.as_f64().unwrap_or(0.0),
                right.as_f64().unwrap_or(0.0),
                bottom.as_f64().unwrap_or(0.0),
                left.as_f64().unwrap_or(0.0),
            ),
            [all] => {
                let pad = all.as_f64().unwrap_or(0.0);
                (pad, pad, pad, pad)
            }
            _ => (0.0, 0.0, 0.0, 0.0),
        },
        _ => (5.0, 10.0, 5.0, 10.0),
    }
}

fn dash_pattern(line_type: echan_model::LineType) -> Option<Vec<f64>> {
    match line_type {
        echan_model::LineType::Solid => None,
        echan_model::LineType::Dashed => Some(vec![4.0, 2.0]),
        echan_model::LineType::Dotted => Some(vec![1.0, 2.0]),
    }
}

fn shadow_from(style: &ShadowStyle) -> Option<Shadow> {
    let blur = style.shadow_blur.unwrap_or(0.0);
    let offset_x = style.shadow_offset_x.unwrap_or(0.0);
    let offset_y = style.shadow_offset_y.unwrap_or(0.0);
    if blur == 0.0 && offset_x == 0.0 && offset_y == 0.0 {
        return None;
    }
    let color = style.shadow_color.as_deref()?;
    let (color, opacity) = paint_color(Some(color));
    Some(Shadow {
        color: color.unwrap_or_else(|| "none".to_string()),
        opacity: opacity.unwrap_or(1.0),
        blur,
        offset_x,
        offset_y,
    })
}

/// Split `rgba(...)` into an SVG `rgb(...)` paint plus opacity, as zrender's
/// SVG writer does (`svg/helper.ts#normalizeColor`).
fn paint_color(color: Option<&str>) -> (Option<String>, Option<f64>) {
    let Some(color) = color else {
        return (None, None);
    };
    let trimmed = color.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("transparent") {
        return (None, None);
    }
    if let Some((red, green, blue, alpha)) = crate::layout::parse_color(trimmed)
        && alpha < 1.0
    {
        return (
            Some(format!(
                "rgb({},{},{})",
                red.round() as i64,
                green.round() as i64,
                blue.round() as i64
            )),
            Some(alpha),
        );
    }
    (Some(color.to_string()), None)
}

/// Format a path coordinate with one decimal, matching zrender's SSR path
/// precision (`svg/helper.ts#getPathPrecision` under `compress`).
fn n(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let rounded = (value * 10.0).round() / 10.0;
    let mut rendered = format!("{rounded:.1}");
    if rendered.contains('.') {
        while rendered.ends_with('0') {
            rendered.pop();
        }
        if rendered.ends_with('.') {
            rendered.pop();
        }
    }
    if rendered == "-0" {
        rendered = "0".to_string();
    }
    rendered
}

// ---------------------------------------------------------------------------
// `path://` icon parsing and resizing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[derive(Debug, Clone)]
enum Segment {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Quad(Point, Point),
    Close,
}

#[derive(Debug, Clone, Copy)]
enum Token {
    Command(char),
    Number(f64),
}

/// Resize an SVG path into `rect`, mirroring
/// `graphic.ts#makePath`/`centerGraphic`/`resizePath` and
/// `BoundingRect#calculateTransform`.
pub(crate) fn transform_icon_path(
    path: &str,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    keep_aspect: bool,
) -> Option<String> {
    let segments = parse_path(path)?;
    let (min_x, min_y, max_x, max_y) = path_bbox(&segments)?;
    let box_width = max_x - min_x;
    let box_height = max_y - min_y;
    if box_width <= 0.0 || box_height <= 0.0 {
        return None;
    }

    let (target_x, target_y, target_width, target_height) = if keep_aspect {
        let aspect = box_width / box_height;
        let mut target_width = height * aspect;
        let target_height = if target_width <= width {
            height
        } else {
            target_width = width;
            target_width / aspect
        };
        let cx = x + width / 2.0;
        let cy = y + height / 2.0;
        (
            cx - target_width / 2.0,
            cy - target_height / 2.0,
            target_width,
            target_height,
        )
    } else {
        (x, y, width, height)
    };

    let scale_x = target_width / box_width;
    let scale_y = target_height / box_height;
    let translate_x = target_x - min_x * scale_x;
    let translate_y = target_y - min_y * scale_y;

    let map = |point: Point| Point {
        x: point.x * scale_x + translate_x,
        y: point.y * scale_y + translate_y,
    };

    let mut out = String::new();
    for segment in &segments {
        match segment {
            Segment::Move(point) => {
                let point = map(*point);
                out.push_str(&format!("M{} {}", n(point.x), n(point.y)));
            }
            Segment::Line(point) => {
                let point = map(*point);
                out.push_str(&format!("L{} {}", n(point.x), n(point.y)));
            }
            Segment::Cubic(c1, c2, end) => {
                let c1 = map(*c1);
                let c2 = map(*c2);
                let end = map(*end);
                out.push_str(&format!(
                    "C{} {} {} {} {} {}",
                    n(c1.x),
                    n(c1.y),
                    n(c2.x),
                    n(c2.y),
                    n(end.x),
                    n(end.y)
                ));
            }
            Segment::Quad(control, end) => {
                let control = map(*control);
                let end = map(*end);
                out.push_str(&format!(
                    "Q{} {} {} {}",
                    n(control.x),
                    n(control.y),
                    n(end.x),
                    n(end.y)
                ));
            }
            Segment::Close => out.push('Z'),
        }
    }
    Some(out)
}

fn tokenize_path(path: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let bytes = path.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let character = bytes[index] as char;
        if character.is_ascii_whitespace() || character == ',' {
            index += 1;
            continue;
        }
        if character.is_ascii_alphabetic() {
            tokens.push(Token::Command(character));
            index += 1;
            continue;
        }
        let start = index;
        if bytes[index] == b'-' || bytes[index] == b'+' {
            index += 1;
        }
        let mut seen_dot = false;
        let mut seen_exponent = false;
        while index < bytes.len() {
            let character = bytes[index] as char;
            if character.is_ascii_digit() {
                index += 1;
            } else if character == '.' && !seen_dot && !seen_exponent {
                seen_dot = true;
                index += 1;
            } else if (character == 'e' || character == 'E') && !seen_exponent {
                seen_exponent = true;
                index += 1;
                if index < bytes.len() && (bytes[index] == b'-' || bytes[index] == b'+') {
                    index += 1;
                }
            } else {
                break;
            }
        }
        if index == start {
            return None;
        }
        let text = std::str::from_utf8(&bytes[start..index]).ok()?;
        tokens.push(Token::Number(text.parse::<f64>().ok()?));
    }
    Some(tokens)
}

fn parse_path(path: &str) -> Option<Vec<Segment>> {
    let tokens = tokenize_path(path)?;
    let mut segments = Vec::new();
    let mut cursor = 0usize;
    let mut current = Point { x: 0.0, y: 0.0 };
    let mut start = current;
    let mut last_cubic: Option<Point> = None;
    let mut last_quad: Option<Point> = None;

    while cursor < tokens.len() {
        let Token::Command(command) = tokens[cursor] else {
            return None;
        };
        cursor += 1;
        let relative = command.is_ascii_lowercase();
        let upper = command.to_ascii_uppercase();
        match upper {
            'M' => {
                let (x, y) = read_pair(&tokens, &mut cursor)?;
                let point = absolute(relative, current, x, y);
                current = point;
                start = point;
                segments.push(Segment::Move(point));
                last_cubic = None;
                last_quad = None;
                while is_number(&tokens, cursor) {
                    let (x, y) = read_pair(&tokens, &mut cursor)?;
                    let point = absolute(relative, current, x, y);
                    current = point;
                    segments.push(Segment::Line(point));
                }
            }
            'L' => {
                last_cubic = None;
                last_quad = None;
                while is_number(&tokens, cursor) {
                    let (x, y) = read_pair(&tokens, &mut cursor)?;
                    let point = absolute(relative, current, x, y);
                    current = point;
                    segments.push(Segment::Line(point));
                }
            }
            'H' => {
                last_cubic = None;
                last_quad = None;
                while is_number(&tokens, cursor) {
                    let x = read_number(&tokens, &mut cursor)?;
                    current = Point {
                        x: if relative { current.x + x } else { x },
                        y: current.y,
                    };
                    segments.push(Segment::Line(current));
                }
            }
            'V' => {
                last_cubic = None;
                last_quad = None;
                while is_number(&tokens, cursor) {
                    let y = read_number(&tokens, &mut cursor)?;
                    current = Point {
                        x: current.x,
                        y: if relative { current.y + y } else { y },
                    };
                    segments.push(Segment::Line(current));
                }
            }
            'C' => {
                while is_number(&tokens, cursor) {
                    let c1 = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    let c2 = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    let end = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    segments.push(Segment::Cubic(c1, c2, end));
                    current = end;
                    last_cubic = Some(c2);
                    last_quad = None;
                }
            }
            'S' => {
                while is_number(&tokens, cursor) {
                    let c1 = match last_cubic {
                        Some(control) => Point {
                            x: 2.0 * current.x - control.x,
                            y: 2.0 * current.y - control.y,
                        },
                        None => current,
                    };
                    let c2 = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    let end = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    segments.push(Segment::Cubic(c1, c2, end));
                    current = end;
                    last_cubic = Some(c2);
                    last_quad = None;
                }
            }
            'Q' => {
                while is_number(&tokens, cursor) {
                    let control = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    let end = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    segments.push(Segment::Quad(control, end));
                    current = end;
                    last_quad = Some(control);
                    last_cubic = None;
                }
            }
            'T' => {
                while is_number(&tokens, cursor) {
                    let control = match last_quad {
                        Some(control) => Point {
                            x: 2.0 * current.x - control.x,
                            y: 2.0 * current.y - control.y,
                        },
                        None => current,
                    };
                    let end = read_absolute_pair(&tokens, &mut cursor, relative, current)?;
                    segments.push(Segment::Quad(control, end));
                    current = end;
                    last_quad = Some(control);
                    last_cubic = None;
                }
            }
            'Z' => {
                segments.push(Segment::Close);
                current = start;
                last_cubic = None;
                last_quad = None;
            }
            _ => return None,
        }
    }
    Some(segments)
}

fn absolute(relative: bool, current: Point, x: f64, y: f64) -> Point {
    if relative {
        Point {
            x: current.x + x,
            y: current.y + y,
        }
    } else {
        Point { x, y }
    }
}

fn read_number(tokens: &[Token], cursor: &mut usize) -> Option<f64> {
    match tokens.get(*cursor)? {
        Token::Number(value) => {
            *cursor += 1;
            Some(*value)
        }
        Token::Command(_) => None,
    }
}

fn read_pair(tokens: &[Token], cursor: &mut usize) -> Option<(f64, f64)> {
    let x = read_number(tokens, cursor)?;
    let y = read_number(tokens, cursor)?;
    Some((x, y))
}

fn read_absolute_pair(
    tokens: &[Token],
    cursor: &mut usize,
    relative: bool,
    current: Point,
) -> Option<Point> {
    let (x, y) = read_pair(tokens, cursor)?;
    Some(absolute(relative, current, x, y))
}

fn is_number(tokens: &[Token], cursor: usize) -> bool {
    matches!(tokens.get(cursor), Some(Token::Number(_)))
}

fn path_bbox(segments: &[Segment]) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut current = Point { x: 0.0, y: 0.0 };

    let include =
        |x: f64, y: f64, min_x: &mut f64, min_y: &mut f64, max_x: &mut f64, max_y: &mut f64| {
            *min_x = min_x.min(x);
            *min_y = min_y.min(y);
            *max_x = max_x.max(x);
            *max_y = max_y.max(y);
        };

    for segment in segments {
        match segment {
            Segment::Move(point) | Segment::Line(point) => {
                include(
                    point.x, point.y, &mut min_x, &mut min_y, &mut max_x, &mut max_y,
                );
                current = *point;
            }
            Segment::Cubic(c1, c2, end) => {
                include_cubic(
                    current, *c1, *c2, *end, &mut min_x, &mut min_y, &mut max_x, &mut max_y,
                );
                current = *end;
            }
            Segment::Quad(control, end) => {
                include_quad(
                    current, *control, *end, &mut min_x, &mut min_y, &mut max_x, &mut max_y,
                );
                current = *end;
            }
            Segment::Close => {}
        }
    }

    if !min_x.is_finite() {
        return None;
    }
    Some((min_x, min_y, max_x, max_y))
}

#[allow(clippy::too_many_arguments)]
fn include_cubic(
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    min_x: &mut f64,
    min_y: &mut f64,
    max_x: &mut f64,
    max_y: &mut f64,
) {
    for point in [p0, p3] {
        *min_x = min_x.min(point.x);
        *min_y = min_y.min(point.y);
        *max_x = max_x.max(point.x);
        *max_y = max_y.max(point.y);
    }
    for t in cubic_extrema(p0.x, p1.x, p2.x, p3.x) {
        let value = cubic_at(p0.x, p1.x, p2.x, p3.x, t);
        *min_x = min_x.min(value);
        *max_x = max_x.max(value);
    }
    for t in cubic_extrema(p0.y, p1.y, p2.y, p3.y) {
        let value = cubic_at(p0.y, p1.y, p2.y, p3.y, t);
        *min_y = min_y.min(value);
        *max_y = max_y.max(value);
    }
}

fn include_quad(
    p0: Point,
    p1: Point,
    p2: Point,
    min_x: &mut f64,
    min_y: &mut f64,
    max_x: &mut f64,
    max_y: &mut f64,
) {
    for point in [p0, p2] {
        *min_x = min_x.min(point.x);
        *min_y = min_y.min(point.y);
        *max_x = max_x.max(point.x);
        *max_y = max_y.max(point.y);
    }
    let tx = ((p0.x - p1.x) / (p0.x + p2.x - 2.0 * p1.x)).clamp(0.0, 1.0);
    let ty = ((p0.y - p1.y) / (p0.y + p2.y - 2.0 * p1.y)).clamp(0.0, 1.0);
    let x = quadratic_at(p0.x, p1.x, p2.x, tx);
    let y = quadratic_at(p0.y, p1.y, p2.y, ty);
    *min_x = min_x.min(x);
    *max_x = max_x.max(x);
    *min_y = min_y.min(y);
    *max_y = max_y.max(y);
}

fn cubic_at(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let onet = 1.0 - t;
    onet * onet * (onet * p0 + 3.0 * t * p1) + t * t * (t * p3 + 3.0 * onet * p2)
}

fn quadratic_at(p0: f64, p1: f64, p2: f64, t: f64) -> f64 {
    let onet = 1.0 - t;
    onet * (onet * p0 + 2.0 * t * p1) + t * t * p2
}

fn cubic_extrema(p0: f64, p1: f64, p2: f64, p3: f64) -> Vec<f64> {
    let a = 9.0 * p1 + 3.0 * p3 - 3.0 * p0 - 9.0 * p2;
    let b = 6.0 * p2 - 12.0 * p1 + 6.0 * p0;
    let c = 3.0 * p1 - 3.0 * p0;
    let mut out = Vec::new();
    if a.abs() < 1e-12 {
        if b.abs() > 1e-12 {
            let t = -c / b;
            if (0.0..=1.0).contains(&t) {
                out.push(t);
            }
        }
    } else {
        let discriminant = b * b - 4.0 * a * c;
        if discriminant >= 0.0 {
            let root = discriminant.sqrt();
            for t in [(-b + root) / (2.0 * a), (-b - root) / (2.0 * a)] {
                if (0.0..=1.0).contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_pointer_matches_pointer_path() {
        assert_eq!(
            built_in_pointer(0.0, 0.0, 6.0, 112.5),
            "M0 12L-6 0L0 -112.5L6 0L0 12"
        );
    }

    #[test]
    fn icon_path_bbox_handles_curves() {
        let segments = parse_path("M0 0C0 10 10 10 10 0").unwrap();
        let (min_x, min_y, max_x, max_y) = path_bbox(&segments).unwrap();
        assert!((min_x - 0.0).abs() < 1e-9);
        assert!((min_y - 0.0).abs() < 1e-9);
        assert!((max_x - 10.0).abs() < 1e-9);
        assert!((max_y - 7.5).abs() < 1e-9);
    }

    #[test]
    fn icon_path_resizes_into_rect() {
        let d = transform_icon_path("M0 0L10 0L10 10L0 10Z", 5.0, 7.0, 20.0, 20.0, false).unwrap();
        assert!(d.starts_with("M5 7"));
        assert!(d.contains("L25 7"));
        assert!(d.contains("L25 27"));
    }

    #[test]
    fn js_numbers_match_echarts() {
        assert_eq!(js_number(70.0), "70");
        assert_eq!(js_number(0.5), "0.5");
        assert_eq!(js_number(-0.0), "0");
    }

    #[test]
    fn formatter_replaces_value_only() {
        assert_eq!(format_label("70", Some("{value}°"), "", ""), "70°");
        assert_eq!(
            format_label("70", Some("function (v) { return v; }"), "", ""),
            "70"
        );
    }

    #[test]
    fn circle_path_matches_zrender_ssr_full_circle() {
        assert_eq!(
            circle_path(400.0, 250.0, 12.5),
            "M412.5 250A12.5 12.5 0 1 1 412.4 248.8A12.5 12.5 0 0 1 412.5 250"
        );
    }

    #[test]
    fn linear_map_clamps_and_maps() {
        let range = [225.0_f64.to_radians(), -45.0_f64.to_radians()];
        assert!(
            (linear_map(70.0, [0.0, 100.0], range, true) - 36.0_f64.to_radians()).abs() < 1e-12
        );
        assert_eq!(linear_map(-10.0, [0.0, 100.0], [10.0, 20.0], true), 10.0);
        assert_eq!(linear_map(110.0, [0.0, 100.0], [10.0, 20.0], true), 20.0);
    }

    #[test]
    fn radial_labels_flip_upside_down() {
        let angle = 0.0;
        // `GaugeView.ts`: `-angle + 2π`, then `+π` when it exceeds `π/2`.
        assert!(
            (label_rotation(Some(&Value::from("radial")), angle) - 3.0 * std::f64::consts::PI)
                .abs()
                < 1e-12
        );
        assert!(
            (label_rotation(Some(&Value::from("tangential")), angle) + std::f64::consts::FRAC_PI_2)
                .abs()
                < 1e-12
        );
        assert!(
            (label_rotation(Some(&Value::from(30.0)), angle) - 30.0_f64.to_radians()).abs() < 1e-12
        );
    }

    #[test]
    fn gauge_commands_place_pointer_and_detail() {
        let option: EChartsOption = serde_json::from_value(serde_json::json!({
            "series": [{
                "type": "gauge",
                "progress": { "show": true, "width": 18 },
                "axisLine": { "lineStyle": { "width": 18 } },
                "axisTick": { "show": false },
                "splitLine": { "length": 15, "lineStyle": { "width": 2, "color": "#999" } },
                "anchor": { "show": true, "showAbove": true, "size": 25, "itemStyle": { "borderWidth": 10 } },
                "title": { "show": false },
                "detail": { "fontSize": 80, "offsetCenter": [0, "70%"] },
                "data": [{ "value": 70, "name": "x" }]
            }]
        }))
        .unwrap();
        let theme = Theme::by_name("light").unwrap();
        let commands = gauge_commands(
            &option.series[0],
            &option,
            &theme,
            Viewport::new(800.0, 500.0),
            &crate::painter::BundledTextMeasurer,
        );

        let pointer = commands
            .iter()
            .find_map(|(_, command)| match command {
                SceneCommand::PathStyled {
                    d,
                    transform: Some(matrix),
                    ..
                } if d == "M0 12L-6 0L0 -112.5L6 0L0 12" => Some(*matrix),
                _ => None,
            })
            .expect("pointer path");
        assert!((pointer[0] - 0.587_785).abs() < 1e-5);
        assert!((pointer[1] - 0.809_017).abs() < 1e-5);
        assert!((pointer[4] - 400.0).abs() < 1e-9);
        assert!((pointer[5] - 250.0).abs() < 1e-9);

        let detail = commands
            .iter()
            .find_map(|(_, command)| match command {
                SceneCommand::Text {
                    text, y, font_size, ..
                } if text == "70" && *font_size == 80.0 => Some(*y),
                _ => None,
            })
            .expect("detail text");
        assert!((detail - 381.25).abs() < 1e-6);
    }
}
