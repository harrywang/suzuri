// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Pie geometry, sector paths, and label layout.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 sources:
//!
//! * circle layout — `chart/pie/pieLayout.ts`, `util/layout.ts#getCircleLayout`
//!   and `util/layout.ts#getViewRectAndCenterForCircleLayout`;
//! * sector angles — `chart/pie/pieLayout.ts` (`pieLayout`), with zrender
//!   `core/PathProxy.ts#normalizeArcAngles`;
//! * sector path — zrender `graphic/helper/roundSector.ts#buildPath`, serialized
//!   through the `svg/SVGPathRebuilder.ts` arc rules;
//! * labels — `chart/pie/labelLayout.ts#pieLabelLayout` plus
//!   `label/labelLayoutHelper.ts#shiftLayoutOnXY` and
//!   `label/labelGuideHelper.ts#limitTurnAngle`/`limitSurfaceAngle`.
//!
//! Angles use ECharts' convention: radians measured clockwise from the positive
//! x axis in a y-down coordinate system, so `point = (cx + r cos θ, cy + r sin θ)`.

use echan_model::{Length, Radius, Series, Theme};
use serde_json::Value;

use crate::painter::TextMeasurer;
use crate::scene::{Anchor, Viewport};

const PI: f64 = std::f64::consts::PI;
const TAU: f64 = std::f64::consts::TAU;
const RADIAN: f64 = PI / 180.0;

/// Resolved pie circle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PieGeometry {
    pub cx: f64,
    pub cy: f64,
    pub r0: f64,
    pub r: f64,
    pub view_left: f64,
    pub view_top: f64,
    pub view_width: f64,
    pub view_height: f64,
}

/// One laid-out sector, in ECharts angle units (radians, y-down).
#[derive(Debug, Clone, PartialEq)]
pub struct SectorLayout {
    pub index: usize,
    pub value: Option<f64>,
    /// Display sweep before the `minAngle`/`padAngle` recalculation; kept so the
    /// recalculation can test `angle === minAngle + padAngle` as ECharts does.
    pub angle: f64,
    pub start: f64,
    pub end: f64,
    pub r0: f64,
    pub r: f64,
}

/// One label placement, including its optional three-point guide line.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelPlacement {
    pub sector_index: usize,
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub anchor: Anchor,
    pub rotate: f64,
    pub line: Option<[(f64, f64); 3]>,
}

/// Resolve the pie circle (`util/layout.ts#getCircleLayout`).
pub fn resolve_geometry(series: &Series, viewport: Viewport) -> PieGeometry {
    // A pie series lays out inside a box spanning the whole viewport
    // (`PieSeries.defaultOption` sets `left/top/right/bottom: 0` and a null
    // width/height), so the layout rect is the viewport.
    let view_left = 0.0;
    let view_top = 0.0;
    let view_width = viewport.width;
    let view_height = viewport.height;
    let size = view_width.min(view_height);

    let (r0_spec, r_spec) = match &series.radius {
        Some(Radius::One(radius)) => (Length::Px(0.0), *radius),
        Some(Radius::Pair(values)) => (
            values.first().copied().unwrap_or(Length::Px(0.0)),
            values.get(1).copied().unwrap_or(Length::Px(0.0)),
        ),
        None => (Length::Px(0.0), Length::Percent(50.0)),
    };
    let center = series
        .center
        .unwrap_or([Length::Percent(50.0), Length::Percent(50.0)]);

    PieGeometry {
        cx: view_left + center[0].resolve(view_width),
        cy: view_top + center[1].resolve(view_height),
        r0: r0_spec.resolve(size / 2.0),
        r: r_spec.resolve(size / 2.0),
        view_left,
        view_top,
        view_width,
        view_height,
    }
}

/// zrender `core/PathProxy.ts#modPI2`.
fn mod_pi2(radian: f64) -> f64 {
    let n = (radian / PI * 1e8).round() / 1e8;
    (n % 2.0) * PI
}

/// zrender `core/PathProxy.ts#normalizeArcAngles`.
pub(crate) fn normalize_arc_angles(angles: &mut [f64; 2], anticlockwise: bool) {
    let mut new_start = mod_pi2(angles[0]);
    if new_start < 0.0 {
        new_start += TAU;
    }
    let delta = new_start - angles[0];
    let mut new_end = angles[1] + delta;
    if !anticlockwise && new_end - new_start >= TAU {
        new_end = new_start + TAU;
    } else if anticlockwise && new_start - new_end >= TAU {
        new_end = new_start - TAU;
    } else if !anticlockwise && new_start > new_end {
        new_end = new_start + (TAU - mod_pi2(new_start - new_end));
    } else if anticlockwise && new_start < new_end {
        new_end = new_start - (TAU - mod_pi2(new_end - new_start));
    }
    angles[0] = new_start;
    angles[1] = new_end;
}

/// `util/number.ts#linearMap`.
fn linear_map(value: f64, domain: [f64; 2], range: [f64; 2]) -> f64 {
    if domain[1] == domain[0] {
        return range[0];
    }
    (value - domain[0]) / (domain[1] - domain[0]) * (range[1] - range[0]) + range[0]
}

/// Lay out sector angles (`chart/pie/pieLayout.ts`).
pub fn sector_layouts(series: &Series, geometry: &PieGeometry) -> Vec<SectorLayout> {
    let start_angle0 = -series.start_angle.unwrap_or(90.0) * RADIAN;
    let end_angle0 = match &series.end_angle {
        Some(Value::String(text)) if text == "auto" => start_angle0 - TAU,
        Some(Value::Number(number)) => -number.as_f64().unwrap_or(0.0) * RADIAN,
        _ => start_angle0 - TAU,
    };
    let pad_angle = series.pad_angle.unwrap_or(0.0) * RADIAN;
    let min_angle = series.min_angle.unwrap_or(0.0) * RADIAN;
    let min_and_pad = min_angle + pad_angle;

    let values: Vec<Option<f64>> = series
        .data
        .iter()
        .map(|item| {
            item.as_ref()
                .and_then(|item| item.value())
                .filter(|value| value.is_finite())
        })
        .collect();
    let valid_count = values.iter().filter(|value| value.is_some()).count();
    let sum: f64 = values.iter().flatten().sum();
    let mut unit_radian = PI / (if sum == 0.0 { valid_count as f64 } else { sum }) * 2.0;

    let clockwise = series.clockwise.unwrap_or(true);
    let rose_type = series.rose_type.as_deref();
    let still_show_zero_sum = series.still_show_zero_sum.unwrap_or(true);
    let max = values.iter().flatten().copied().fold(0.0_f64, f64::max);
    let extent = [0.0, max];

    let dir = if clockwise { 1.0 } else { -1.0 };
    let mut angles = [start_angle0, end_angle0];
    normalize_arc_angles(&mut angles, !clockwise);
    let (start_angle, end_angle) = (angles[0], angles[1]);
    let half_pad = dir * pad_angle / 2.0;
    let angle_range = (end_angle - start_angle).abs();

    let mut rest_angle = angle_range;
    let mut value_sum_larger_than_min = 0.0;
    let mut current = start_angle;
    let mut layouts = Vec::with_capacity(values.len());

    for (index, value) in values.iter().enumerate() {
        let Some(value) = value else {
            layouts.push(SectorLayout {
                index,
                value: None,
                angle: f64::NAN,
                start: f64::NAN,
                end: f64::NAN,
                r0: geometry.r0,
                r: if rose_type.is_some() {
                    f64::NAN
                } else {
                    geometry.r
                },
            });
            continue;
        };

        let mut angle = if rose_type != Some("area") {
            if sum == 0.0 && still_show_zero_sum {
                unit_radian
            } else {
                value * unit_radian
            }
        } else {
            angle_range / valid_count as f64
        };

        if angle < min_and_pad {
            angle = min_and_pad;
            rest_angle -= min_and_pad;
        } else {
            value_sum_larger_than_min += value;
        }

        let sector_end = current + dir * angle;
        let (actual_start, actual_end) = if pad_angle > angle {
            let midpoint = current + dir * angle / 2.0;
            (midpoint, midpoint)
        } else {
            (current + half_pad, sector_end - half_pad)
        };
        let radius = if rose_type.is_some() {
            linear_map(*value, extent, [geometry.r0, geometry.r])
        } else {
            geometry.r
        };
        layouts.push(SectorLayout {
            index,
            value: Some(*value),
            angle,
            start: actual_start,
            end: actual_end,
            r0: geometry.r0,
            r: radius,
        });
        current = sector_end;
    }

    // Some sector was constrained by `minAngle`/`padAngle`; the rest must be
    // rescaled. When the requested range is under a full turn this branch also
    // runs for unconstrained data and rescales every value against `restAngle`
    // (this is why `endAngle: 360` produces a half circle).
    if rest_angle < TAU && valid_count > 0 {
        if rest_angle <= 1e-3 {
            let angle = angle_range / valid_count as f64;
            for layout in layouts.iter_mut() {
                if layout.value.is_none() {
                    continue;
                }
                layout.angle = angle;
                if angle < pad_angle {
                    let midpoint = start_angle + dir * (layout.index as f64 + 0.5) * angle;
                    layout.start = midpoint;
                    layout.end = midpoint;
                } else {
                    layout.start = start_angle + dir * layout.index as f64 * angle + half_pad;
                    layout.end = start_angle + dir * (layout.index as f64 + 1.0) * angle - half_pad;
                }
            }
        } else {
            unit_radian = rest_angle / value_sum_larger_than_min;
            current = start_angle;
            for layout in layouts.iter_mut() {
                let Some(value) = layout.value else {
                    continue;
                };
                let angle = if layout.angle == min_and_pad {
                    min_and_pad
                } else {
                    value * unit_radian
                };
                if angle < pad_angle {
                    let midpoint = current + dir * angle / 2.0;
                    layout.start = midpoint;
                    layout.end = midpoint;
                } else {
                    layout.start = current + half_pad;
                    layout.end = current + dir * angle - half_pad;
                }
                current += dir * angle;
            }
        }
    }

    layouts
}

/// Format a coordinate like zrender's SSR path builder (`precision = 1`).
fn n1(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let mut rendered = format!("{:.1}", value);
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

/// Minimal zrender `svg/SVGPathRebuilder` port for the sector path.
struct PathOut {
    parts: Vec<String>,
    start: bool,
    precision: f64,
}

impl PathOut {
    fn new() -> Self {
        Self {
            parts: Vec::new(),
            start: true,
            // zrender SSR writes paths with `compress`, so
            // `svg/helper.ts#getPathPrecision` returns 1 (one decimal).
            precision: 10.0,
        }
    }

    fn add(&mut self, command: &str, values: &[f64]) {
        self.start = command == "Z";
        if values.is_empty() {
            self.parts.push(command.to_string());
            return;
        }
        let joined: Vec<String> = values
            .iter()
            .map(|value| {
                let rounded = (value * self.precision).round() / self.precision;
                n1(rounded)
            })
            .collect();
        self.parts.push(format!("{command}{}", joined.join(" ")));
    }

    fn move_to(&mut self, x: f64, y: f64) {
        self.add("M", &[x, y]);
    }

    fn line_to(&mut self, x: f64, y: f64) {
        self.add("L", &[x, y]);
    }

    fn close(&mut self) {
        self.add("Z", &[]);
    }

    fn arc(
        &mut self,
        cx: f64,
        cy: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) {
        let d_theta = end_angle - start_angle;
        let clockwise = !anticlockwise;
        let d_theta_positive = d_theta.abs();
        let is_circle = (d_theta_positive - TAU).abs() < 1e-4
            || (if clockwise {
                d_theta >= TAU
            } else {
                -d_theta >= TAU
            });
        let unified = if d_theta > 0.0 {
            d_theta % TAU
        } else {
            d_theta % TAU + TAU
        };
        let large = if is_circle {
            true
        } else if d_theta_positive.abs() < 1e-4 {
            false
        } else {
            (unified >= PI) == clockwise
        };
        let x0 = cx + radius * start_angle.cos();
        let y0 = cy + radius * start_angle.sin();
        if self.start {
            self.move_to(x0, y0);
        }
        if is_circle {
            let p = 1.0 / self.precision;
            let delta = (if clockwise { 1.0 } else { -1.0 }) * (TAU - p);
            self.add(
                "A",
                &[
                    radius,
                    radius,
                    0.0,
                    1.0,
                    if clockwise { 1.0 } else { 0.0 },
                    cx + radius * (start_angle + delta).cos(),
                    cy + radius * (start_angle + delta).sin(),
                ],
            );
            if p > 1e-2 {
                self.add(
                    "A",
                    &[
                        radius,
                        radius,
                        0.0,
                        0.0,
                        if clockwise { 1.0 } else { 0.0 },
                        x0,
                        y0,
                    ],
                );
            }
        } else {
            let x = cx + radius * end_angle.cos();
            let y = cy + radius * end_angle.sin();
            self.add(
                "A",
                &[
                    radius,
                    radius,
                    0.0,
                    if large { 1.0 } else { 0.0 },
                    if clockwise { 1.0 } else { 0.0 },
                    x,
                    y,
                ],
            );
        }
    }

    fn finish(self) -> String {
        self.parts.join("")
    }
}

/// Resolve `itemStyle.borderRadius` to four corner radii.
///
/// Semantics: `chart/helper/sectorHelper.ts#getSectorCornerRadius` (percentage
/// radii resolve against `|r - r0|`) and zrender
/// `roundSector.ts#normalizeCornerRadius`.
pub fn corner_radii(series: &Series, sector: &SectorLayout) -> [f64; 4] {
    let Some(value) = series
        .item_style
        .as_ref()
        .and_then(|style| style.border_radius.as_ref())
    else {
        return [0.0; 4];
    };
    let dr = (sector.r - sector.r0).abs();
    let parsed: Vec<f64> = match value {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| parse_corner_value(item, dr))
            .collect(),
        other => parse_corner_value(other, dr)
            .map(|value| vec![value, value, value, value])
            .unwrap_or_default(),
    };
    match parsed.len() {
        0 => [0.0; 4],
        1 => [parsed[0], parsed[0], 0.0, 0.0],
        2 => [parsed[0], parsed[0], parsed[1], parsed[1]],
        3 => [parsed[0], parsed[1], parsed[2], parsed[2]],
        _ => [parsed[0], parsed[1], parsed[2], parsed[3]],
    }
}

fn parse_corner_value(value: &Value, total: f64) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim();
            if let Some(percent) = text.strip_suffix('%') {
                percent
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .map(|value| total * value / 100.0)
            } else {
                text.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

/// zrender `roundSector.ts#intersect`.
#[allow(clippy::too_many_arguments)]
fn intersect(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    x3: f64,
    y3: f64,
) -> Option<(f64, f64)> {
    let dx10 = x1 - x0;
    let dy10 = y1 - y0;
    let dx32 = x3 - x2;
    let dy32 = y3 - y2;
    let mut t = dy32 * dx10 - dx32 * dy10;
    if t * t < 1e-4 {
        return None;
    }
    t = (dx32 * (y0 - y2) - dy32 * (x0 - x2)) / t;
    Some((x0 + t * dx10, y0 + t * dy10))
}

struct CornerTangents {
    cx: f64,
    cy: f64,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

/// zrender `roundSector.ts#computeCornerTangents`.
fn compute_corner_tangents(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    radius: f64,
    cr: f64,
    clockwise: bool,
) -> CornerTangents {
    let x01 = x0 - x1;
    let y01 = y0 - y1;
    let lo = (if clockwise { cr } else { -cr }) / (x01 * x01 + y01 * y01).sqrt();
    let ox = lo * y01;
    let oy = -lo * x01;
    let x11 = x0 + ox;
    let y11 = y0 + oy;
    let x10 = x1 + ox;
    let y10 = y1 + oy;
    let x00 = (x11 + x10) / 2.0;
    let y00 = (y11 + y10) / 2.0;
    let dx = x10 - x11;
    let dy = y10 - y11;
    let d2 = dx * dx + dy * dy;
    let r = radius - cr;
    let s = x11 * y10 - x10 * y11;
    let d = (if dy < 0.0 { -1.0 } else { 1.0 }) * (r * r * d2 - s * s).max(0.0).sqrt();
    let mut cx0 = (s * dy - dx * d) / d2;
    let mut cy0 = (-s * dx - dy * d) / d2;
    let cx1 = (s * dy + dx * d) / d2;
    let cy1 = (-s * dx + dy * d) / d2;
    let dx0 = cx0 - x00;
    let dy0 = cy0 - y00;
    let dx1 = cx1 - x00;
    let dy1 = cy1 - y00;
    if dx0 * dx0 + dy0 * dy0 > dx1 * dx1 + dy1 * dy1 {
        cx0 = cx1;
        cy0 = cy1;
    }
    CornerTangents {
        cx: cx0,
        cy: cy0,
        x0: -ox,
        y0: -oy,
        x1: cx0 * (radius / r - 1.0),
        y1: cy0 * (radius / r - 1.0),
    }
}

/// Build a sector path, including `borderRadius` (`roundSector.ts#buildPath`).
pub fn sector_path(
    geometry: &PieGeometry,
    sector: &SectorLayout,
    clockwise: bool,
    corner_radius: [f64; 4],
) -> String {
    let mut out = PathOut::new();
    let mut radius = sector.r.max(0.0);
    let mut inner_radius = sector.r0.max(0.0);
    let has_radius = radius > 0.0;
    let has_inner = inner_radius > 0.0;
    if !has_radius && !has_inner {
        return String::new();
    }
    if !has_radius {
        radius = inner_radius;
        inner_radius = 0.0;
    }
    if inner_radius > radius {
        std::mem::swap(&mut radius, &mut inner_radius);
    }

    let start_angle = sector.start;
    let end_angle = sector.end;
    if start_angle.is_nan() || end_angle.is_nan() {
        return String::new();
    }
    let cx = geometry.cx;
    let cy = geometry.cy;
    let e = 1e-4;

    let mut arc = (end_angle - start_angle).abs();
    let modulo = if arc > TAU { arc % TAU } else { 0.0 };
    if modulo > e {
        arc = modulo;
    }

    if radius <= e {
        out.move_to(cx, cy);
    } else if arc > TAU - e {
        out.move_to(
            cx + radius * start_angle.cos(),
            cy + radius * start_angle.sin(),
        );
        out.arc(cx, cy, radius, start_angle, end_angle, !clockwise);
        if inner_radius > e {
            out.move_to(
                cx + inner_radius * end_angle.cos(),
                cy + inner_radius * end_angle.sin(),
            );
            out.arc(cx, cy, inner_radius, end_angle, start_angle, clockwise);
        }
    } else {
        let xrs = radius * start_angle.cos();
        let yrs = radius * start_angle.sin();
        let xire = inner_radius * end_angle.cos();
        let yire = inner_radius * end_angle.sin();
        let has_arc = arc > e;

        let mut icr_start = f64::NAN;
        let mut icr_end = f64::NAN;
        let mut ocr_start = f64::NAN;
        let mut ocr_end = f64::NAN;
        let mut limited_ocr_max = f64::NAN;
        let mut limited_icr_max = f64::NAN;
        let mut ocr_max = f64::NAN;
        let mut icr_max = f64::NAN;

        if has_arc {
            [icr_start, icr_end, ocr_start, ocr_end] = corner_radius;
            let half_rd = (radius - inner_radius).abs() / 2.0;
            let ocrs = half_rd.min(ocr_start);
            let ocre = half_rd.min(ocr_end);
            let icrs = half_rd.min(icr_start);
            let icre = half_rd.min(icr_end);
            limited_ocr_max = ocrs.max(ocre);
            ocr_max = limited_ocr_max;
            limited_icr_max = icrs.max(icre);
            icr_max = limited_icr_max;

            if ocr_max > e || icr_max > e {
                let xre = radius * end_angle.cos();
                let yre = radius * end_angle.sin();
                let xirs = inner_radius * start_angle.cos();
                let yirs = inner_radius * start_angle.sin();
                if arc < PI
                    && let Some(point) = intersect(xrs, yrs, xirs, yirs, xre, yre, xire, yire)
                {
                    let x0 = xrs - point.0;
                    let y0 = yrs - point.1;
                    let x1 = xre - point.0;
                    let y1 = yre - point.1;
                    let a = 1.0
                        / (((x0 * x1 + y0 * y1)
                            / ((x0 * x0 + y0 * y0).sqrt() * (x1 * x1 + y1 * y1).sqrt()))
                        .acos()
                            / 2.0)
                            .sin();
                    let b = (point.0 * point.0 + point.1 * point.1).sqrt();
                    limited_ocr_max = ocr_max.min((radius - b) / (a + 1.0));
                    limited_icr_max = icr_max.min((inner_radius - b) / (a - 1.0));
                }
            }
        }

        if !has_arc {
            out.move_to(cx + xrs, cy + yrs);
        } else if limited_ocr_max > e {
            let cr_start = ocr_start.min(limited_ocr_max);
            let cr_end = ocr_end.min(limited_ocr_max);
            let xre = radius * end_angle.cos();
            let yre = radius * end_angle.sin();
            let xirs = inner_radius * start_angle.cos();
            let yirs = inner_radius * start_angle.sin();
            let ct0 = compute_corner_tangents(xirs, yirs, xrs, yrs, radius, cr_start, clockwise);
            let ct1 = compute_corner_tangents(xre, yre, xire, yire, radius, cr_end, clockwise);
            out.move_to(cx + ct0.cx + ct0.x0, cy + ct0.cy + ct0.y0);
            if limited_ocr_max < ocr_max && cr_start == cr_end {
                out.arc(
                    cx + ct0.cx,
                    cy + ct0.cy,
                    limited_ocr_max,
                    ct0.y0.atan2(ct0.x0),
                    ct1.y0.atan2(ct1.x0),
                    !clockwise,
                );
            } else {
                if cr_start > 0.0 {
                    out.arc(
                        cx + ct0.cx,
                        cy + ct0.cy,
                        cr_start,
                        ct0.y0.atan2(ct0.x0),
                        ct0.y1.atan2(ct0.x1),
                        !clockwise,
                    );
                }
                out.arc(
                    cx,
                    cy,
                    radius,
                    (ct0.cy + ct0.y1).atan2(ct0.cx + ct0.x1),
                    (ct1.cy + ct1.y1).atan2(ct1.cx + ct1.x1),
                    !clockwise,
                );
                if cr_end > 0.0 {
                    out.arc(
                        cx + ct1.cx,
                        cy + ct1.cy,
                        cr_end,
                        ct1.y1.atan2(ct1.x1),
                        ct1.y0.atan2(ct1.x0),
                        !clockwise,
                    );
                }
            }
        } else {
            out.move_to(cx + xrs, cy + yrs);
            out.arc(cx, cy, radius, start_angle, end_angle, !clockwise);
        }

        if inner_radius <= e || !has_arc {
            out.line_to(cx + xire, cy + yire);
        } else if limited_icr_max > e {
            let xre = radius * end_angle.cos();
            let yre = radius * end_angle.sin();
            let xirs = inner_radius * start_angle.cos();
            let yirs = inner_radius * start_angle.sin();
            let cr_start = icr_start.min(limited_icr_max);
            let cr_end = icr_end.min(limited_icr_max);
            let ct0 =
                compute_corner_tangents(xire, yire, xre, yre, inner_radius, -cr_end, clockwise);
            let ct1 =
                compute_corner_tangents(xrs, yrs, xirs, yirs, inner_radius, -cr_start, clockwise);
            out.line_to(cx + ct0.cx + ct0.x0, cy + ct0.cy + ct0.y0);
            if limited_icr_max < icr_max && cr_start == cr_end {
                out.arc(
                    cx + ct0.cx,
                    cy + ct0.cy,
                    limited_icr_max,
                    ct0.y0.atan2(ct0.x0),
                    ct1.y0.atan2(ct1.x0),
                    !clockwise,
                );
            } else {
                if cr_end > 0.0 {
                    out.arc(
                        cx + ct0.cx,
                        cy + ct0.cy,
                        cr_end,
                        ct0.y0.atan2(ct0.x0),
                        ct0.y1.atan2(ct0.x1),
                        !clockwise,
                    );
                }
                out.arc(
                    cx,
                    cy,
                    inner_radius,
                    (ct0.cy + ct0.y1).atan2(ct0.cx + ct0.x1),
                    (ct1.cy + ct1.y1).atan2(ct1.cx + ct1.x1),
                    clockwise,
                );
                if cr_start > 0.0 {
                    out.arc(
                        cx + ct1.cx,
                        cy + ct1.cy,
                        cr_start,
                        ct1.y1.atan2(ct1.x1),
                        ct1.y0.atan2(ct1.x0),
                        !clockwise,
                    );
                }
            }
        } else {
            out.line_to(cx + xire, cy + yire);
            out.arc(cx, cy, inner_radius, end_angle, start_angle, clockwise);
        }
    }

    out.close();
    out.finish()
}

/// `util/number.ts#getPercentSeats`: largest-remainder percentages that sum to
/// 100 (used by `{d}` in pie label formatters).
fn percent_seats(values: &[Option<f64>], precision: u32) -> Vec<f64> {
    let sum: f64 = values.iter().flatten().sum();
    if sum == 0.0 {
        return vec![0.0; values.len()];
    }
    let digits = 10_f64.powi(precision as i32);
    let votes: Vec<f64> = values
        .iter()
        .map(|value| value.unwrap_or(0.0) / sum * digits * 100.0)
        .collect();
    let target = digits * 100.0;
    let mut seats: Vec<f64> = votes.iter().map(|votes| votes.floor()).collect();
    let mut remainders: Vec<f64> = votes
        .iter()
        .zip(&seats)
        .map(|(votes, seat)| votes - seat)
        .collect();
    let mut current: f64 = seats.iter().sum();
    while current < target {
        let mut max = f64::NEG_INFINITY;
        let mut max_index = 0;
        for (index, remainder) in remainders.iter().enumerate() {
            if *remainder > max {
                max = *remainder;
                max_index = index;
            }
        }
        seats[max_index] += 1.0;
        remainders[max_index] = 0.0;
        current += 1.0;
    }
    seats.into_iter().map(|seat| seat / digits).collect()
}

fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn looks_like_javascript(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("function") || trimmed.contains("=>")
}

/// Resolve the label text: `label.formatter` when present, otherwise the data
/// name (`PieSeries#getFormattedLabel` / `PieView` default text).
fn label_text(series: &Series, index: usize, percent: f64, series_name: &str) -> String {
    let item = series.data.get(index).and_then(|item| item.as_ref());
    let name = item.and_then(|item| item.name()).unwrap_or("");
    let formatter = series
        .label
        .as_ref()
        .and_then(|label| label.formatter.as_deref());
    let Some(formatter) = formatter else {
        return name.to_string();
    };
    if looks_like_javascript(formatter) {
        return name.to_string();
    }
    let value = item.and_then(|item| item.value()).unwrap_or(0.0);
    let value_text = format_number(value);
    let percent_text = format_number(percent);
    let rendered = formatter
        .replace("{value}", &value_text)
        .replace("{c}", &value_text)
        .replace("{b}", name)
        .replace("{a}", series_name)
        .replace("{d}", &percent_text);
    if rendered.contains('{') || rendered.contains('}') {
        return value_text;
    }
    rendered
}

/// Label placement state, mirroring `pie/labelLayout.ts#LabelLayout`.
struct LabelItem {
    sector_index: usize,
    text: String,
    x: f64,
    y: f64,
    rect_y: f64,
    rect_height: f64,
    len: f64,
    len2: f64,
    line: Option<[(f64, f64); 3]>,
    align_to: String,
    label_distance: f64,
    edge_distance: f64,
    bleed_margin: f64,
    anchor: Anchor,
    rotate: f64,
}

/// `label/labelLayoutHelper.ts#shiftLayoutOnXY` for the y axis.
fn shift_layout_on_y(list: &mut [LabelItem], min_bound: f64, max_bound: f64) -> bool {
    let len = list.len();
    if len < 2 {
        return false;
    }
    list.sort_by(|a, b| {
        a.rect_y
            .partial_cmp(&b.rect_y)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut last_pos = 0.0;
    let mut adjusted = false;
    for item in list.iter_mut() {
        let delta = item.rect_y - last_pos;
        if delta < 0.0 {
            item.rect_y -= delta;
            item.y -= delta;
            adjusted = true;
        }
        last_pos = item.rect_y + item.rect_height;
    }

    fn shift_list(list: &mut [LabelItem], delta: f64, start: usize, end: usize) {
        for item in &mut list[start..end] {
            item.rect_y += delta;
            item.y += delta;
        }
    }

    fn squeeze_gaps(list: &mut [LabelItem], delta: f64, max_squeeze_percent: f64) {
        let len = list.len();
        let mut gaps = Vec::with_capacity(len.saturating_sub(1));
        let mut total_gaps = 0.0;
        for index in 1..len {
            let previous = &list[index - 1];
            let gap = (list[index].rect_y - previous.rect_y - previous.rect_height).max(0.0);
            gaps.push(gap);
            total_gaps += gap;
        }
        if total_gaps == 0.0 {
            return;
        }
        let percent = (delta.abs() / total_gaps).min(max_squeeze_percent);
        if delta > 0.0 {
            for (index, gap) in gaps.iter().enumerate().take(len - 1) {
                shift_list(list, gap * percent, 0, index + 1);
            }
        } else {
            for index in (1..len).rev() {
                let movement = gaps[index - 1] * percent;
                shift_list(list, -movement, index, len);
            }
        }
    }

    fn squeeze_when_bailout(list: &mut [LabelItem], delta: f64) {
        let len = list.len();
        let dir = if delta < 0.0 { -1.0 } else { 1.0 };
        let mut delta = delta.abs();
        let move_each = (delta / (len - 1) as f64).ceil();
        for index in 0..len - 1 {
            if dir > 0.0 {
                shift_list(list, move_each, 0, index + 1);
            } else {
                shift_list(list, -move_each, len - index - 1, len);
            }
            delta -= move_each;
            if delta <= 0.0 {
                return;
            }
        }
    }

    let mut min_gap = list[0].rect_y - min_bound;
    let mut max_gap = {
        let last = &list[len - 1];
        max_bound - last.rect_y - last.rect_height
    };
    if min_gap < 0.0 {
        squeeze_gaps(list, -min_gap, 0.8);
    }
    if max_gap < 0.0 {
        squeeze_gaps(list, max_gap, 0.8);
    }
    min_gap = list[0].rect_y - min_bound;
    max_gap = {
        let last = &list[len - 1];
        max_bound - last.rect_y - last.rect_height
    };

    fn take_bounds_gap(
        list: &mut [LabelItem],
        gap_this_bound: f64,
        gap_other_bound: f64,
        move_dir: f64,
    ) {
        let len = list.len();
        if gap_this_bound < 0.0 {
            let move_from_max_gap = gap_other_bound.min(-gap_this_bound);
            if move_from_max_gap > 0.0 {
                shift_list(list, move_from_max_gap * move_dir, 0, len);
                let remained = move_from_max_gap + gap_this_bound;
                if remained < 0.0 {
                    squeeze_gaps(list, -remained * move_dir, 1.0);
                }
            } else {
                squeeze_gaps(list, -gap_this_bound * move_dir, 1.0);
            }
        }
    }

    take_bounds_gap(list, min_gap, max_gap, 1.0);
    take_bounds_gap(list, max_gap, min_gap, -1.0);

    min_gap = list[0].rect_y - min_bound;
    max_gap = {
        let last = &list[len - 1];
        max_bound - last.rect_y - last.rect_height
    };
    if min_gap < 0.0 {
        squeeze_when_bailout(list, -min_gap);
    }
    if max_gap < 0.0 {
        squeeze_when_bailout(list, max_gap);
    }

    adjusted
}

/// `pie/labelLayout.ts#recalculateX`: align the shifted labels on an ellipse.
fn recalculate_x(list: &mut [LabelItem], cx: f64, cy: f64, r: f64, dir: f64) {
    struct Semi {
        r_b: f64,
        max_y: f64,
        indices: Vec<usize>,
    }
    let mut top = Semi {
        r_b: 0.0,
        max_y: 0.0,
        indices: Vec::new(),
    };
    let mut bottom = Semi {
        r_b: 0.0,
        max_y: 0.0,
        indices: Vec::new(),
    };
    for (index, item) in list.iter().enumerate() {
        if item.align_to != "none" {
            continue;
        }
        let semi = if item.y > cy { &mut bottom } else { &mut top };
        let dy = (item.y - cy).abs();
        if dy >= semi.max_y {
            let dx = item.x - cx - item.len2 * dir;
            let r_a = r + item.len;
            let r_b = if dx.abs() < r_a {
                (dy * dy / (1.0 - dx * dx / r_a / r_a)).sqrt()
            } else {
                r_a
            };
            semi.r_b = r_b;
            semi.max_y = dy;
        }
        semi.indices.push(index);
    }
    for semi in [top, bottom] {
        let r_b2 = semi.r_b * semi.r_b;
        if r_b2 == 0.0 {
            continue;
        }
        for index in semi.indices {
            let item = &mut list[index];
            let dy = (item.y - cy).abs();
            let r_a = r + item.len;
            let r_a2 = r_a * r_a;
            let dx = ((1.0 - dy * dy / r_b2) * r_a2).abs().sqrt();
            item.x = cx + (dx + item.len2) * dir;
        }
    }
}

/// `pie/labelLayout.ts#adjustSingleSide`.
fn adjust_single_side(
    list: &mut [LabelItem],
    cx: f64,
    cy: f64,
    r: f64,
    dir: f64,
    view_top: f64,
    view_height: f64,
) {
    if list.len() < 2 {
        return;
    }
    if shift_layout_on_y(list, view_top, view_top + view_height) {
        recalculate_x(list, cx, cy, r, dir);
    }
}

/// Place outer labels, guide lines, and `avoidLabelOverlap`.
#[allow(clippy::too_many_arguments)]
pub fn place_labels(
    series: &Series,
    sectors: &[SectorLayout],
    geometry: &PieGeometry,
    _viewport: Viewport,
    font_size: f64,
    series_name: &str,
    _theme: &Theme,
    _measurer: &dyn TextMeasurer,
) -> Vec<Option<LabelPlacement>> {
    let label = series.label.as_ref();
    let show = label.and_then(|label| label.show).unwrap_or(true);
    let mut placements: Vec<Option<LabelPlacement>> = vec![None; sectors.len()];
    if !show {
        return placements;
    }

    let label_line = series.label_line.as_ref();
    let line_show = label_line.and_then(|line| line.show).unwrap_or(true);
    let line_len = label_line
        .and_then(|line| line.length)
        .unwrap_or(Length::Px(15.0))
        .resolve(geometry.view_width);
    let line_len2 = label_line
        .and_then(|line| line.length2)
        .unwrap_or(Length::Px(30.0))
        .resolve(geometry.view_width);

    let position = label
        .and_then(|label| label.position.as_deref())
        .unwrap_or("outer");
    let align_to = label
        .and_then(|label| label.align_to.as_deref())
        .unwrap_or("none");
    let distance = label
        .and_then(|label| label.distance_to_label_line)
        .unwrap_or(5.0);
    let edge_distance = label
        .and_then(|label| label.edge_distance)
        .unwrap_or(Length::Percent(25.0))
        .resolve(geometry.view_width);
    let bleed_margin = label
        .and_then(|label| label.bleed_margin)
        .unwrap_or_else(|| {
            if geometry.view_width.min(geometry.view_height) > 200.0 {
                10.0
            } else {
                2.0
            }
        });
    let min_show_angle = series.min_show_label_angle.unwrap_or(0.0) * RADIAN;
    let percent_precision = series.percent_precision.unwrap_or(2.0) as u32;
    let values: Vec<Option<f64>> = sectors.iter().map(|sector| sector.value).collect();
    let seats = percent_seats(&values, percent_precision);

    let is_inside = position == "inside" || position == "inner";
    let is_center = position == "center";
    let mut items: Vec<LabelItem> = Vec::new();

    for (index, sector) in sectors.iter().enumerate() {
        if sector.start.is_nan() || sector.end.is_nan() {
            continue;
        }
        if (sector.end - sector.start).abs() < min_show_angle {
            continue;
        }
        let mid = (sector.start + sector.end) / 2.0;
        let nx = mid.cos();
        let ny = mid.sin();
        let text = label_text(
            series,
            index,
            seats.get(index).copied().unwrap_or(0.0),
            series_name,
        );

        let (text_x, text_y, anchor, line) = if is_center {
            (geometry.cx, geometry.cy, Anchor::Middle, None)
        } else {
            let radius = if is_inside {
                (sector.r + sector.r0) / 2.0
            } else {
                sector.r
            };
            let x1 = radius * nx + geometry.cx;
            let y1 = radius * ny + geometry.cy;
            let mut text_x = x1 + nx * 3.0;
            let text_y = y1 + ny * 3.0;
            if is_inside {
                (text_x, text_y, Anchor::Middle, None)
            } else {
                let x2 = x1 + nx * (line_len + geometry.r - sector.r);
                let y2 = y1 + ny * (line_len + geometry.r - sector.r);
                let x3 = x2 + if nx < 0.0 { -1.0 } else { 1.0 } * line_len2;
                let y3 = y2;
                if align_to == "edge" {
                    text_x = if nx < 0.0 {
                        geometry.view_left + edge_distance
                    } else {
                        geometry.view_left + geometry.view_width - edge_distance
                    };
                } else {
                    text_x = x3 + if nx < 0.0 { -distance } else { distance };
                }
                let anchor = if align_to == "edge" {
                    if nx > 0.0 { Anchor::End } else { Anchor::Start }
                } else if nx > 0.0 {
                    Anchor::Start
                } else {
                    Anchor::End
                };
                let points = if line_show {
                    Some([(x1, y1), (x2, y2), (x3, y3)])
                } else {
                    None
                };
                (text_x, y3, anchor, points)
            }
        };

        // `label.rotate`: a number of degrees, or `'radial'`/`true`.
        let rotate_value = label.and_then(|label| label.rotate.as_ref());
        let rotate = match rotate_value {
            Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
            Some(Value::Bool(true)) => radial_degrees(nx, mid),
            Some(Value::String(text)) if text == "radial" => radial_degrees(nx, mid),
            _ => 0.0,
        };

        if is_center || is_inside {
            placements[index] = Some(LabelPlacement {
                sector_index: index,
                text,
                x: text_x,
                y: text_y,
                anchor,
                rotate,
                line: None,
            });
        } else {
            items.push(LabelItem {
                sector_index: index,
                text,
                x: text_x,
                y: text_y,
                // `computeLabelGeometry` with `marginDefault: [1, 0, 1, 0]`
                // expands the text bbox by one pixel vertically; zrender's SSR
                // line height is one em.
                rect_y: text_y - font_size / 2.0 - 1.0,
                rect_height: font_size + 2.0,
                len: line_len,
                len2: line_len2,
                line,
                align_to: align_to.to_string(),
                label_distance: distance,
                edge_distance,
                bleed_margin,
                anchor,
                rotate,
            });
        }
    }

    let has_rotate = items.iter().any(|item| item.rotate != 0.0);
    let avoid_overlap = series.avoid_label_overlap.unwrap_or(true);
    if !has_rotate && avoid_overlap {
        let mut left = Vec::new();
        let mut right = Vec::new();
        for item in items.drain(..) {
            if item.x < geometry.cx {
                left.push(item);
            } else {
                right.push(item);
            }
        }
        adjust_single_side(
            &mut right,
            geometry.cx,
            geometry.cy,
            geometry.r,
            1.0,
            geometry.view_top,
            geometry.view_height,
        );
        adjust_single_side(
            &mut left,
            geometry.cx,
            geometry.cy,
            geometry.r,
            -1.0,
            geometry.view_top,
            geometry.view_height,
        );
        // Recompute the guide line from the final label position
        // (`pie/labelLayout.ts`, the trailing loop).
        for item in left.into_iter().chain(right) {
            let mut line = item.line;
            if let Some(points) = line.as_mut() {
                let dist = points[1].0 - points[2].0;
                if item.align_to == "edge" {
                    let real_width = 0.0;
                    if item.x < geometry.cx {
                        points[2].0 = geometry.view_left
                            + item.edge_distance
                            + real_width
                            + item.label_distance;
                    } else {
                        points[2].0 = geometry.view_left + geometry.view_width
                            - item.edge_distance
                            - real_width
                            - item.label_distance;
                    }
                } else if item.x < geometry.cx {
                    points[2].0 = item.x + item.label_distance;
                } else {
                    points[2].0 = item.x - item.label_distance;
                }
                points[1].0 = points[2].0 + dist;
                points[1].1 = item.y;
                points[2].1 = item.y;
            }
            let _ = item.bleed_margin;
            placements[item.sector_index] = Some(LabelPlacement {
                sector_index: item.sector_index,
                text: item.text,
                x: item.x,
                y: item.y,
                anchor: item.anchor,
                rotate: item.rotate,
                line,
            });
        }
    } else {
        for item in items {
            placements[item.sector_index] = Some(LabelPlacement {
                sector_index: item.sector_index,
                text: item.text,
                x: item.x,
                y: item.y,
                anchor: item.anchor,
                rotate: item.rotate,
                line: item.line,
            });
        }
    }

    placements
}

fn radial_degrees(nx: f64, mid: f64) -> f64 {
    let radial = if nx < 0.0 { -mid + PI } else { -mid };
    radial / RADIAN
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pie_series(json: &str) -> Series {
        serde_json::from_str(json).expect("series must parse")
    }

    fn viewport() -> Viewport {
        Viewport::new(800.0, 500.0)
    }

    #[test]
    fn geometry_defaults_to_half_the_shorter_side() {
        let series = pie_series(r#"{"type":"pie","data":[{"value":1,"name":"a"}],"radius":"50%"}"#);
        let geometry = resolve_geometry(&series, viewport());
        assert_eq!(geometry.cx, 400.0);
        assert_eq!(geometry.cy, 250.0);
        assert_eq!(geometry.r0, 0.0);
        assert_eq!(geometry.r, 125.0);
    }

    #[test]
    fn geometry_resolves_a_radius_pair_and_center() {
        let series = pie_series(
            r#"{"type":"pie","radius":["40%","70%"],"center":["50%","70%"],"data":[1]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        assert_eq!(geometry.cx, 400.0);
        assert_eq!(geometry.cy, 350.0);
        assert_eq!(geometry.r0, 100.0);
        assert_eq!(geometry.r, 175.0);
    }

    #[test]
    fn sector_angles_follow_values_clockwise_from_start() {
        let series = pie_series(
            r#"{"type":"pie","data":[
                {"value":1048,"name":"a"},{"value":735,"name":"b"},
                {"value":580,"name":"c"},{"value":484,"name":"d"},
                {"value":300,"name":"e"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        assert_eq!(sectors.len(), 5);
        // startAngle 90 => 3π/2 after normalization.
        assert!((sectors[0].start - 3.0 * std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        let sweep = 1048.0 / 3147.0 * std::f64::consts::TAU;
        assert!((sectors[0].end - (sectors[0].start + sweep)).abs() < 1e-9);
        assert_eq!(sectors[0].r, 125.0);
        assert_eq!(sectors[0].r0, 0.0);
    }

    #[test]
    fn rose_area_gives_equal_sectors_and_value_scaled_radii() {
        let series = pie_series(
            r#"{"type":"pie","radius":[50,250],"roseType":"area","data":[
                {"value":40,"name":"a"},{"value":38,"name":"b"},
                {"value":32,"name":"c"},{"value":30,"name":"d"},
                {"value":28,"name":"e"},{"value":26,"name":"f"},
                {"value":22,"name":"g"},{"value":18,"name":"h"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        assert_eq!(sectors.len(), 8);
        let step = std::f64::consts::TAU / 8.0;
        for (index, sector) in sectors.iter().enumerate() {
            assert!(
                (sector.end - sector.start - step).abs() < 1e-9,
                "sector {index}"
            );
        }
        let radii: Vec<f64> = sectors.iter().map(|sector| sector.r).collect();
        assert_eq!(
            radii,
            vec![250.0, 240.0, 210.0, 200.0, 190.0, 180.0, 160.0, 140.0]
        );
    }

    #[test]
    fn explicit_start_and_end_angles_are_normalized_and_rescaled() {
        let series = pie_series(
            r#"{"type":"pie","radius":["40%","70%"],"center":["50%","70%"],
                "startAngle":180,"endAngle":360,"data":[1048,735,580,484,300]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        assert!((sectors[0].start - std::f64::consts::PI).abs() < 1e-9);
        assert!((sectors.last().unwrap().end - std::f64::consts::TAU).abs() < 1e-9);
        // The requested range is a half turn, so each sweep is halved.
        let sweep = 1048.0 / 3147.0 * std::f64::consts::PI;
        assert!((sectors[0].end - sectors[0].start - sweep).abs() < 1e-9);
    }

    #[test]
    fn plain_sector_path_matches_the_reference_start_and_arc() {
        let series = pie_series(
            r#"{"type":"pie","data":[{"value":1048,"name":"a"},{"value":735,"name":"b"},
                {"value":580,"name":"c"},{"value":484,"name":"d"},{"value":300,"name":"e"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        let path = sector_path(&geometry, &sectors[0], true, [0.0; 4]);
        assert_eq!(
            path, "M400 125A125 125 0 0 1 508.4 312.3L400 250Z",
            "{path}"
        );
    }

    #[test]
    fn rounded_donut_path_uses_the_corner_radius() {
        let series = pie_series(
            r#"{"type":"pie","radius":["40%","70%"],
                "itemStyle":{"borderRadius":10},
                "data":[{"value":1048,"name":"a"},{"value":735,"name":"b"},
                {"value":580,"name":"c"},{"value":484,"name":"d"},{"value":300,"name":"e"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        let radii = corner_radii(&series, &sectors[0]);
        assert_eq!(radii, [10.0, 10.0, 10.0, 10.0]);
        let path = sector_path(&geometry, &sectors[0], true, radii);
        assert!(path.contains("A10 10"), "{path}");
        assert!(path.ends_with('Z'), "{path}");
        // The reference starts on the rounded outer start corner.
        assert!(path.starts_with("M400 85.3A10 10 0 0 1"), "{path}");
    }

    #[test]
    fn outer_label_matches_the_reference_geometry() {
        let series = pie_series(
            r#"{"type":"pie","data":[{"value":1048,"name":"Search Engine"},
                {"value":735,"name":"Direct"},{"value":580,"name":"Email"},
                {"value":484,"name":"Union Ads"},{"value":300,"name":"Video Ads"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        let labels = place_labels(
            &series,
            &sectors,
            &geometry,
            viewport(),
            12.0,
            "Access From",
            &Theme::light(),
            &crate::BundledTextMeasurer,
        );
        let first = labels[0].as_ref().expect("first label");
        assert_eq!(first.text, "Search Engine");
        assert_eq!(first.anchor, Anchor::Start);
        assert!((first.x - 556.1736).abs() < 0.05, "{}", first.x);
        assert!((first.y - 179.879).abs() < 0.05, "{}", first.y);
        let line = first.line.expect("label line");
        // Reference polyline: `508.2 187.4 521.2 179.9 551.2 179.9`.
        assert!((line[0].0 - 508.19).abs() < 0.05, "{line:?}");
        assert!((line[0].1 - 187.39).abs() < 0.05, "{line:?}");
        assert!((line[1].0 - 521.17).abs() < 0.05, "{line:?}");
        assert!((line[2].0 - 551.17).abs() < 0.05, "{line:?}");
    }

    #[test]
    fn avoid_overlap_clamps_top_and_bottom_rose_labels() {
        let series = pie_series(
            r#"{"type":"pie","radius":[50,250],"roseType":"area","data":[
                {"value":40,"name":"rose 1"},{"value":38,"name":"rose 2"},
                {"value":32,"name":"rose 3"},{"value":30,"name":"rose 4"},
                {"value":28,"name":"rose 5"},{"value":26,"name":"rose 6"},
                {"value":22,"name":"rose 7"},{"value":18,"name":"rose 8"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        let labels = place_labels(
            &series,
            &sectors,
            &geometry,
            viewport(),
            12.0,
            "Nightingale Chart",
            &Theme::light(),
            &crate::BundledTextMeasurer,
        );
        assert!((labels[0].as_ref().unwrap().y - 7.0).abs() < 0.05);
        assert!((labels[3].as_ref().unwrap().y - 493.0).abs() < 0.05);
        assert!((labels[7].as_ref().unwrap().y - 7.0).abs() < 0.05);
    }

    #[test]
    fn hidden_labels_return_none() {
        let series = pie_series(
            r#"{"type":"pie","label":{"show":false},"labelLine":{"show":false},"data":[1,2,3]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        let labels = place_labels(
            &series,
            &sectors,
            &geometry,
            viewport(),
            12.0,
            "",
            &Theme::light(),
            &crate::BundledTextMeasurer,
        );
        assert!(labels.iter().all(Option::is_none));
    }

    #[test]
    fn percent_formatter_uses_the_sector_share() {
        let series = pie_series(
            r#"{"type":"pie","label":{"formatter":"{b}: {d}%"},
                "data":[{"value":75,"name":"A"},{"value":25,"name":"B"}]}"#,
        );
        let geometry = resolve_geometry(&series, viewport());
        let sectors = sector_layouts(&series, &geometry);
        let labels = place_labels(
            &series,
            &sectors,
            &geometry,
            viewport(),
            12.0,
            "",
            &Theme::light(),
            &crate::BundledTextMeasurer,
        );
        assert_eq!(labels[0].as_ref().unwrap().text, "A: 75%");
        assert_eq!(labels[1].as_ref().unwrap().text, "B: 25%");
    }
}
