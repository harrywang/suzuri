// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Cartesian heatmap series.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 source:
//!
//! * cell geometry — `chart/heatmap/HeatmapView.ts#_renderOnGridLike`:
//!   `width = xAxis.getBandWidth() + 0.5`, centred on `dataToPoint([x, y])`;
//! * colour mapping — the continuous `visualMap` ramp
//!   (`visual/VisualMapping.ts`), implemented in [`crate::visual_map`];
//! * label contrast — zrender `Path#getInsideTextFill`/`getInsideTextStroke`
//!   (`graphic/Path.ts`), light text gets the cell colour as a halo.
//!
//! Only the two-category-axis Cartesian form is admitted; `echan-core` diagnoses
//! every other coordinate system.

use echan_model::{Series, Theme};

use crate::scene::{Anchor, ChartScene, SceneCommand, TextBaseline};
use crate::visual_map::ColorRamp;

/// Paint one heatmap series into `plot = (left, top, width, height)`.
#[allow(clippy::too_many_arguments)]
pub fn draw_heatmap(
    scene: &mut ChartScene,
    series: &Series,
    ramp: Option<&ColorRamp>,
    fallback_color: &str,
    x_count: usize,
    y_count: usize,
    plot: (f64, f64, f64, f64),
    theme: &Theme,
) {
    if x_count == 0 || y_count == 0 {
        return;
    }
    let (left, top, width, height) = plot;
    let x_band = width / x_count as f64;
    let y_band = height / y_count as f64;
    let cell_width = x_band + 0.5;
    let cell_height = y_band + 0.5;

    let label = series.label.as_ref();
    let show_label = label.and_then(|label| label.show).unwrap_or(false);
    let font_size = label
        .and_then(|label| label.font_size)
        .unwrap_or(theme.font_size as f64);
    let series_name = series.name.as_deref().unwrap_or("");

    for item in series.data.iter().flatten() {
        let Some(x_index) = item.pair(0) else {
            continue;
        };
        let Some(y_index) = item.pair(1) else {
            continue;
        };
        let Some(value) = item.value() else {
            continue;
        };
        if x_index < 0.0 || y_index < 0.0 || x_index >= x_count as f64 || y_index >= y_count as f64
        {
            continue;
        }
        let cx = left + (x_index + 0.5) / x_count as f64 * width;
        let cy = top + (1.0 - (y_index + 0.5) / y_count as f64) * height;
        let cell_x = cx - cell_width / 2.0;
        let cell_y = cy - cell_height / 2.0;
        let fill = ramp
            .map(|ramp| ramp.color(value))
            .unwrap_or_else(|| fallback_color.to_string());

        scene.push(SceneCommand::Rect {
            x: cell_x,
            y: cell_y,
            width: cell_width,
            height: cell_height,
            rx: 0.0,
            fill: Some(fill.clone()),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
        });

        if !show_label {
            continue;
        }
        let value_text = format_number(value);
        let text = match label.and_then(|label| label.formatter.as_deref()) {
            Some(formatter) if !looks_like_javascript(formatter) => {
                let name = item.name().unwrap_or("");
                formatter
                    .replace("{c}", &value_text)
                    .replace("{value}", &value_text)
                    .replace("{b}", name)
                    .replace("{a}", series_name)
            }
            _ => value_text,
        };
        let text_fill = label
            .and_then(|label| label.color.clone())
            .unwrap_or_else(|| inside_label_fill(&fill).to_string());
        // zrender `getInsideTextStroke`: in light mode a light label gets the
        // path fill as an outline; a dark label gets none.
        let stroke = if label.and_then(|label| label.color.as_ref()).is_none()
            && parse_lum(&text_fill) >= 0.4
        {
            Some(fill)
        } else {
            None
        };
        scene.push(SceneCommand::Text {
            x: cx,
            y: cy,
            text,
            fill: text_fill,
            fill_opacity: None,
            stroke: stroke.clone(),
            stroke_width: if stroke.is_some() { 2.0 } else { 0.0 },
            stroke_opacity: None,
            font_size,
            font_weight: None,
            anchor: Anchor::Middle,
            baseline: TextBaseline::Central,
            rotate: 0.0,
        });
    }
}

/// zrender `Path#getInsideTextFill`: dark, lighter, or light label colour.
fn inside_label_fill(color: &str) -> &'static str {
    let lum = parse_lum(color);
    if lum > 0.5 {
        "#333"
    } else if lum > 0.2 {
        "#eee"
    } else {
        "#ccc"
    }
}

/// zrender `lum(color, 0)` (`tool/color.ts`).
fn parse_lum(color: &str) -> f64 {
    let (red, green, blue, alpha) = match crate::layout::parse_color(color) {
        Some(channels) => channels,
        None => return 0.0,
    };
    (0.299 * red + 0.587 * green + 0.114 * blue) * alpha / 255.0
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
