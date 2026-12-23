// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Cartesian layout: option + theme + viewport -> `ChartScene`.
//!
//! The geometry follows the pinned ECharts 6.0.0 sources:
//!
//! * grid defaults and `containLabel` — `src/coord/cartesian/GridModel.ts`
//!   (`left: '15%'`, `top: 65`, `right: '10%'`, `bottom: 80`) and
//!   `src/coord/cartesian/Grid.ts` (`_updateScale`, resize-on-contain);
//! * axes — `src/coord/axisDefault.ts` (line/tick/split defaults, margins);
//! * interval ticks — `src/scale/Interval.ts` and `src/scale/helper.ts`;
//! * category bands — `src/coord/Axis.ts` (`getBandWidth`);
//! * line smoothing — zrender `src/graphic/helper/smoothBezier.ts`
//!   (`smooth: true` becomes `0.5`, `LineView.ts` `getSmooth`);
//! * bars — `src/layout/barGrid.ts` (`doCalBarWidthAndOffset`);
//! * title and legend defaults — `src/component/title/install.ts` and
//!   `src/component/legend/LegendModel.ts`.
//!
//! Layout is painter-independent and never consults fixture identifiers
//! (ADR-0062 discipline).

use echan_model::{
    Axis, AxisType, BoundaryGap, DataItem, EChartsOption, Grid, Legend, LegendOption, LineType,
    MarkLineEntry, Position, Radius, Series, Smooth, SymbolSize, Theme, Title, TitleOption,
};
use serde_json::Value;

use crate::heatmap::draw_heatmap;
use crate::painter::{BundledTextMeasurer, TextMeasurer, num};
use crate::scale::{CategoryScale, LinearScale, LogScale};
use crate::scene::{Anchor, ChartScene, SceneCommand, TextBaseline, Viewport};
use crate::visual_map::{
    ColorRamp, applies_to_series, draw_piecewise_visual_map, draw_visual_map, is_piecewise,
    piecewise_color,
};

/// Outcome of a layout pass: the scene plus non-fatal diagnostics.
#[derive(Debug, Clone)]
pub struct LayoutResult {
    pub scene: ChartScene,
    pub diagnostics: Vec<echan_model::Diagnostic>,
}

/// Lay out one option document with the bundled deterministic text metrics.
pub fn layout(option: &EChartsOption, theme: &Theme, viewport: Viewport) -> LayoutResult {
    layout_with_measurer(option, theme, viewport, &BundledTextMeasurer)
}

/// Lay out one option document with an explicit text measurer (D14).
pub fn layout_with_measurer(
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) -> LayoutResult {
    let mut scene = ChartScene::new(viewport);
    scene.background = option
        .background_color
        .as_ref()
        .and_then(|color| color.color())
        .map(str::to_string)
        .filter(|color| color != "transparent")
        .or_else(|| {
            if theme.background == "transparent" {
                None
            } else {
                Some(theme.background.clone())
            }
        });

    if uses_polar(option) {
        layout_polar(&mut scene, option, theme, viewport, measurer);
        if let Some(legend) = first_legend(option.legend.as_ref()) {
            draw_legend(&mut scene, legend, option, theme, viewport, measurer);
        }
        if let Some(title) = first_title(option.title.as_ref()) {
            draw_title(&mut scene, title, theme, viewport, measurer);
        }
        return LayoutResult {
            scene,
            diagnostics: Vec::new(),
        };
    }

    if crate::radar::uses_radar(option) {
        crate::radar::layout_radar(&mut scene, option, theme, viewport, measurer);
        if let Some(legend) = first_legend(option.legend.as_ref()) {
            draw_legend(&mut scene, legend, option, theme, viewport, measurer);
        }
        if let Some(title) = first_title(option.title.as_ref()) {
            draw_title(&mut scene, title, theme, viewport, measurer);
        }
        return LayoutResult {
            scene,
            diagnostics: Vec::new(),
        };
    }

    if crate::sunburst::uses_sunburst(option) {
        crate::sunburst::layout_sunburst(&mut scene, option, theme, viewport, measurer);
        if let Some(legend) = first_legend(option.legend.as_ref()) {
            draw_legend(&mut scene, legend, option, theme, viewport, measurer);
        }
        if let Some(title) = first_title(option.title.as_ref()) {
            draw_title(&mut scene, title, theme, viewport, measurer);
        }
        return LayoutResult {
            scene,
            diagnostics: Vec::new(),
        };
    }

    // Pie and gauge are both centre-based and can share one option document
    // (for example a pie on the left and a gauge on the right). Draw every
    // non-Cartesian series before the single legend/title pass so neither
    // family is dropped when the other is present.
    let has_pie = option.series.iter().any(|series| series.kind() == "pie");
    let has_gauge = option.series.iter().any(|series| series.kind() == "gauge");
    if has_pie || has_gauge {
        if has_pie {
            draw_pie(&mut scene, option, theme, viewport, measurer);
        }
        if has_gauge {
            draw_gauge(&mut scene, option, theme, viewport, measurer);
        }
        if let Some(legend) = first_legend(option.legend.as_ref()) {
            draw_legend(&mut scene, legend, option, theme, viewport, measurer);
        }
        if let Some(title) = first_title(option.title.as_ref()) {
            draw_title(&mut scene, title, theme, viewport, measurer);
        }
        return LayoutResult {
            scene,
            diagnostics: Vec::new(),
        };
    }

    let x_axes: Vec<Option<&Axis>> = if option.x_axes().is_empty() {
        vec![None]
    } else {
        option.x_axes().iter().map(Some).collect()
    };
    let y_axes: Vec<Option<&Axis>> = if option.y_axes().is_empty() {
        vec![None]
    } else {
        option.y_axes().iter().map(Some).collect()
    };

    // Axis and series binding: `gridId` / `xAxisId` / `yAxisId` take
    // precedence over the index forms. The matrix corpus carries dozens of
    // grids and axes, so its series reference their axes by id.
    let binding = AxisBinding::new(option);

    let x_categories: Vec<Vec<String>> = x_axes
        .iter()
        .enumerate()
        .map(|(index, axis)| {
            if default_axis_type(*axis) == AxisType::Category {
                collect_categories(*axis, option, &binding.series_x, index)
            } else {
                Vec::new()
            }
        })
        .collect();
    let y_categories: Vec<Vec<String>> = y_axes
        .iter()
        .enumerate()
        .map(|(index, axis)| {
            if default_axis_type(*axis) == AxisType::Category {
                collect_categories(*axis, option, &binding.series_y, index)
            } else {
                Vec::new()
            }
        })
        .collect();

    let x_scales: Vec<Scale> = x_axes
        .iter()
        .enumerate()
        .map(|(index, axis)| {
            build_scale(
                default_axis_type(*axis),
                *axis,
                &x_categories[index],
                option,
                &binding,
                true,
                index,
            )
        })
        .collect();
    let y_scales: Vec<Scale> = y_axes
        .iter()
        .enumerate()
        .map(|(index, axis)| {
            build_scale(
                default_axis_type(*axis),
                *axis,
                &y_categories[index],
                option,
                &binding,
                false,
                index,
            )
        })
        .collect();

    let matrix_layout = option
        .matrix
        .as_ref()
        .map(|matrix| crate::matrix::layout(matrix, viewport));
    if let (Some(matrix), Some(layout)) = (option.matrix.as_ref(), matrix_layout.as_ref()) {
        crate::matrix::draw(&mut scene, matrix, layout, theme, measurer);
    }

    let grid_count = option.grids().len().max(1);
    let mut plots: Vec<Plot> = (0..grid_count)
        .map(|index| {
            let grid = option.grids().get(index);
            if let (Some(grid), Some(layout)) = (grid, matrix_layout.as_ref())
                && grid.coordinate_system.as_deref() == Some("matrix")
                && let Some(rect) = crate::matrix::grid_rect(layout, grid)
            {
                return resolve_plot_in(
                    Some(grid),
                    Plot {
                        left: rect.x,
                        top: rect.y,
                        width: rect.width,
                        height: rect.height,
                    },
                );
            }
            resolve_plot(grid, viewport)
        })
        .collect();

    // `containLabel` grows the grid until the axis labels fit
    // (`Grid.ts#_updateScale` outer-bounds pass). A hidden axis reserves no
    // space (`Grid.ts` skips axes where `shouldAxisShow` is false). The bundled
    // metrics make the result deterministic across hosts (D14).
    for (grid_index, plot) in plots.iter_mut().enumerate() {
        if !option
            .grids()
            .get(grid_index)
            .and_then(|grid| grid.contain_label)
            .unwrap_or(false)
        {
            continue;
        }
        for (axis_index, axis) in x_axes.iter().enumerate() {
            if binding.x_grid[axis_index] != grid_index
                || !axis_visible(*axis)
                || !axis_labels_visible(*axis)
            {
                continue;
            }
            let margin = axis
                .and_then(|axis| axis.axis_label.as_ref())
                .and_then(|label| label.margin)
                .unwrap_or(8.0);
            let x_label_height = max_label_height(&x_scales[axis_index], *axis, theme, measurer);
            if axis_position(*axis, true) == AxisPosition::Top {
                plot.top += x_label_height + margin;
            }
            plot.height = (plot.height - (x_label_height + margin)).max(1.0);
        }
        for (axis_index, axis) in y_axes.iter().enumerate() {
            if binding.y_grid[axis_index] != grid_index
                || !axis_visible(*axis)
                || !axis_labels_visible(*axis)
            {
                continue;
            }
            let margin = axis
                .and_then(|axis| axis.axis_label.as_ref())
                .and_then(|label| label.margin)
                .unwrap_or(8.0);
            let y_label_width = max_label_width(&y_scales[axis_index], *axis, theme, measurer);
            if axis_position(*axis, false) == AxisPosition::Right {
                plot.width = (plot.width - (y_label_width + margin)).max(1.0);
            } else {
                plot.left += y_label_width + margin;
                plot.width = (plot.width - (y_label_width + margin)).max(1.0);
            }
        }
    }

    // `Grid.ts#resize` (ECharts 6): the resolved layout rect is the starting
    // point; then the grid shrinks until its axis labels (and names) fit the
    // outer bounds. The default `outerBoundsMode: 'auto'` uses
    // `grid.outerBounds` (the whole canvas by default) with
    // `outerBoundsContain: 'all'`, `'same'` uses the grid rect itself, and
    // `'none'` disables the pass.
    for (grid_index, plot) in plots.iter_mut().enumerate() {
        let grid = option.grids().get(grid_index);
        // The full distribution registers the legacy `containLabel` pass
        // (`echarts.all.ts` `use(LegacyGridContainLabel)`), so it keeps the
        // sampled pass above and does not enter this one.
        if grid.and_then(|grid| grid.contain_label).unwrap_or(false) {
            continue;
        }
        let mode = grid.and_then(|grid| grid.outer_bounds_mode.as_deref());
        let clamp = (
            parse_clamp_option(
                grid.and_then(|grid| grid.outer_bounds_clamp_width.as_ref()),
                plot.width,
                plot.width * 0.25,
            ),
            parse_clamp_option(
                grid.and_then(|grid| grid.outer_bounds_clamp_height.as_ref()),
                plot.height,
                plot.height * 0.25,
            ),
        );
        let contain = grid.and_then(|grid| grid.outer_bounds_contain.as_deref());
        let include_names = contain != Some("axisLabel");
        let (bounds, clamp) = match mode {
            None | Some("auto") => (resolve_outer_bounds(grid, viewport), clamp),
            Some("same") => (*plot, clamp),
            // `'none'` opts out; an invalid value logs in dev and skips.
            _ => continue,
        };
        apply_outer_bounds(
            plot,
            viewport,
            &bounds,
            grid_index,
            &binding,
            &x_axes,
            &y_axes,
            &x_scales,
            &y_scales,
            &x_categories,
            &y_categories,
            theme,
            measurer,
            include_names,
            clamp,
        );
    }

    // Axis pairing: a series names both axes; an axis sits in the grid its
    // model points at (`gridIndex`), and its opposite axis is the one used by
    // the first series that references it.
    let paired_y: Vec<usize> = (0..x_axes.len())
        .map(|x_index| {
            option
                .series
                .iter()
                .enumerate()
                .find(|(index, _)| binding.series_x.get(*index).copied().unwrap_or(0) == x_index)
                .map(|(index, _)| binding.series_y.get(index).copied().unwrap_or(0))
                .unwrap_or(0)
                .min(y_scales.len().saturating_sub(1))
        })
        .collect();
    let paired_x: Vec<usize> = (0..y_axes.len())
        .map(|y_index| {
            option
                .series
                .iter()
                .enumerate()
                .find(|(index, _)| binding.series_y.get(*index).copied().unwrap_or(0) == y_index)
                .map(|(index, _)| binding.series_x.get(index).copied().unwrap_or(0))
                .unwrap_or(0)
                .min(x_scales.len().saturating_sub(1))
        })
        .collect();

    for (grid_index, plot) in plots.iter().enumerate() {
        let plot = *plot;
        // `createAxisBiulders`: `defaultNameMoveOverlap = !containLabel`.
        let move_overlap = !option
            .grids()
            .get(grid_index)
            .and_then(|grid| grid.contain_label)
            .unwrap_or(false);
        for (y_index, axis) in y_axes.iter().enumerate() {
            if binding.y_grid[y_index] == grid_index {
                draw_split_area(&mut scene, &y_scales[y_index], *axis, false, &plot, theme);
            }
        }
        for (x_index, axis) in x_axes.iter().enumerate() {
            if binding.x_grid[x_index] == grid_index {
                draw_split_area(&mut scene, &x_scales[x_index], *axis, true, &plot, theme);
            }
        }
        for (x_index, axis) in x_axes.iter().enumerate() {
            if binding.x_grid[x_index] == grid_index {
                draw_split_lines(&mut scene, &x_scales[x_index], *axis, true, &plot, theme);
            }
        }
        for (y_index, axis) in y_axes.iter().enumerate() {
            if binding.y_grid[y_index] == grid_index {
                draw_split_lines(&mut scene, &y_scales[y_index], *axis, false, &plot, theme);
            }
        }
        for (x_index, axis) in x_axes.iter().enumerate() {
            if binding.x_grid[x_index] != grid_index {
                continue;
            }
            draw_axis(
                &mut scene,
                &x_scales[x_index],
                &y_scales[paired_y[x_index]],
                *axis,
                true,
                &plot,
                theme,
                measurer,
                &x_categories[x_index],
                viewport,
                move_overlap,
            );
        }
        for (y_index, axis) in y_axes.iter().enumerate() {
            if binding.y_grid[y_index] != grid_index {
                continue;
            }
            draw_axis(
                &mut scene,
                &y_scales[y_index],
                &x_scales[paired_x[y_index]],
                *axis,
                false,
                &plot,
                theme,
                measurer,
                &y_categories[y_index],
                viewport,
                move_overlap,
            );
        }
    }

    // Bar series that share an axis pair share one band layout; every other
    // pair keeps its own (`barGrid.ts#doCalBarWidthAndOffset`).
    let mut bar_groups: Vec<((usize, usize), Vec<usize>)> = Vec::new();
    for (index, series) in option.series.iter().enumerate() {
        if series.kind() != "bar" {
            continue;
        }
        let key = (
            binding.series_x[index].min(x_scales.len() - 1),
            binding.series_y[index].min(y_scales.len() - 1),
        );
        if let Some((_, indices)) = bar_groups.iter_mut().find(|(group, _)| *group == key) {
            indices.push(index);
        } else {
            bar_groups.push((key, vec![index]));
        }
    }
    type BarLayout = (
        (usize, usize),
        std::collections::BTreeMap<usize, BarSlot>,
        bool,
    );
    let bar_layouts: Vec<BarLayout> = bar_groups
        .iter()
        .map(|((x_index, y_index), indices)| {
            let horizontal = !x_scales[*x_index].is_category() && y_scales[*y_index].is_category();
            let plot = plots[binding.x_grid[*x_index].min(grid_count - 1)];
            let layout = plan_bars(
                &option.series,
                indices,
                &x_categories[*x_index],
                &y_categories[*y_index],
                &x_scales[*x_index],
                &y_scales[*y_index],
                &plot,
                horizontal,
            );
            ((*x_index, *y_index), layout, horizontal)
        })
        .collect();

    let parallel_layout = if crate::parallel::uses_parallel(option) {
        crate::parallel::prepare(option, viewport)
    } else {
        None
    };

    let stacks = build_stacks(option, &binding);
    // Lower `z` paints first (`SeriesModel.defaultOption.z = 2`); without any
    // `z` the option order is kept, so existing scenes are untouched.
    let paint_order: Vec<usize> = if option.series.iter().any(|series| series.z.is_some()) {
        let mut order: Vec<usize> = (0..option.series.len()).collect();
        order.sort_by(|left, right| {
            option.series[*left]
                .z
                .unwrap_or(2.0)
                .total_cmp(&option.series[*right].z.unwrap_or(2.0))
        });
        order
    } else {
        (0..option.series.len()).collect()
    };
    for index in paint_order {
        let series = &option.series[index];
        let color = series_color(series, theme, index, option.color.as_deref());
        let stacked = stacks[index].as_ref();
        let x_index = binding.series_x[index].min(x_scales.len() - 1);
        let y_index = binding.series_y[index].min(y_scales.len() - 1);
        let plot = plots[binding.x_grid[x_index].min(grid_count - 1)];
        let x_scale = &x_scales[x_index];
        let y_scale = &y_scales[y_index];
        match series.kind() {
            "line" => draw_line(
                &mut scene, series, &color, x_scale, y_scale, &plot, theme, measurer, stacked,
            ),
            "bar" => {
                // A continuous `visualMap` with `dimension` colours each bar
                // from its own source value (`visualEncoding.ts`).
                let item_colors: Option<Vec<Option<String>>> = option
                    .visual_map
                    .as_ref()
                    .and_then(|maps| maps.primary())
                    .filter(|map| map.dimension.is_some())
                    .map(|map| {
                        let ramp = ColorRamp::from_option(map, option, &color);
                        series
                            .visual_values
                            .iter()
                            .map(|value| value.map(|value| ramp.color(value)))
                            .collect()
                    });
                let bar_layout = bar_layouts
                    .iter()
                    .find(|((group_x, group_y), _, _)| *group_x == x_index && *group_y == y_index);
                draw_bar(
                    &mut scene,
                    series,
                    &color,
                    x_scale,
                    y_scale,
                    &plot,
                    theme,
                    measurer,
                    bar_layout.and_then(|(_, layout, _)| layout.get(&index)),
                    stacked,
                    bar_layout.is_some_and(|(_, _, horizontal)| *horizontal),
                    item_colors.as_deref(),
                );
            }
            "scatter" => {
                // A piecewise `visualMap` with a category `dimension` colours
                // each item by its own dimension value
                // (`component/visualMap/visualEncoding.ts`).
                let item_colors: Option<Vec<Option<String>>> = option
                    .visual_map
                    .as_ref()
                    .and_then(|maps| maps.primary())
                    .filter(|map| is_piecewise(map) && applies_to_series(map, index))
                    .map(|map| {
                        series
                            .data
                            .iter()
                            .map(|item| item.as_ref().and_then(|item| piecewise_color(map, item)))
                            .collect()
                    });
                draw_scatter(
                    &mut scene,
                    series,
                    &color,
                    x_scale,
                    y_scale,
                    &plot,
                    theme,
                    measurer,
                    item_colors.as_deref(),
                );
            }
            "parallel" => {
                if let Some(layout) = &parallel_layout {
                    crate::parallel::draw_series(&mut scene, layout, option, series, theme, index);
                }
            }
            "candlestick" => draw_candlestick(&mut scene, series, x_scale, y_scale, &plot),
            "heatmap" => {
                let ramp = option
                    .visual_map
                    .as_ref()
                    .and_then(|map| map.primary())
                    .map(|map| ColorRamp::from_option(map, option, &color));
                draw_heatmap(
                    &mut scene,
                    series,
                    ramp.as_ref(),
                    &color,
                    x_categories[x_index].len(),
                    y_categories[y_index].len(),
                    (plot.left, plot.top, plot.width, plot.height),
                    theme,
                );
            }
            _ => {}
        }
        draw_mark_lines(
            &mut scene, series, &color, x_scale, y_scale, &plot, theme, measurer,
        );
    }

    if let Some(layout) = &parallel_layout {
        crate::parallel::draw_axes(&mut scene, layout, theme, measurer);
    }

    if let Some(visual_map) = &option.visual_map
        && let Some(map) = visual_map.primary()
    {
        let fallback = option
            .series
            .iter()
            .position(|series| series.kind() == "heatmap")
            .map(|index| series_color(&option.series[index], theme, index, option.color.as_deref()))
            .unwrap_or_else(|| theme.palette.first().cloned().unwrap_or_default());
        if is_piecewise(map) {
            draw_piecewise_visual_map(&mut scene, map, viewport, theme, measurer);
        } else {
            let ramp = ColorRamp::from_option(map, option, &fallback);
            draw_visual_map(&mut scene, map, &ramp, viewport, theme, measurer);
        }
    }

    draw_legends(&mut scene, option, theme, viewport, measurer);
    if let Some(title) = first_title(option.title.as_ref()) {
        draw_title(&mut scene, title, theme, viewport, measurer);
    }

    LayoutResult {
        scene,
        diagnostics: Vec::new(),
    }
}

/// A resolved Cartesian plotting rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Plot {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl Plot {
    fn right(self) -> f64 {
        self.left + self.width
    }

    fn bottom(self) -> f64 {
        self.top + self.height
    }

    fn x(self, normalized: f64) -> f64 {
        self.left + normalized * self.width
    }

    fn y(self, normalized: f64) -> f64 {
        self.top + (1.0 - normalized) * self.height
    }
}

/// Side of the grid an axis is drawn on (`axis.position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxisPosition {
    Top,
    Bottom,
    Left,
    Right,
}

impl AxisPosition {
    /// Outward direction along the axis' normal, in scene coordinates
    /// (`+1` points right/down).
    fn outward(self) -> f64 {
        match self {
            AxisPosition::Bottom | AxisPosition::Right => 1.0,
            AxisPosition::Top | AxisPosition::Left => -1.0,
        }
    }
}

fn axis_position(axis: Option<&Axis>, is_x: bool) -> AxisPosition {
    match (axis.and_then(|axis| axis.position.as_deref()), is_x) {
        (Some("top"), true) => AxisPosition::Top,
        (Some("right"), false) => AxisPosition::Right,
        (Some("left"), false) => AxisPosition::Left,
        (Some("bottom"), true) => AxisPosition::Bottom,
        (_, true) => AxisPosition::Bottom,
        (_, false) => AxisPosition::Left,
    }
}

#[derive(Debug, Clone)]
enum Scale {
    Category(CategoryScale),
    Linear(LinearScale),
    Log(LogScale),
}

impl Scale {
    fn normalize(&self, value: f64) -> f64 {
        match self {
            Scale::Category(scale) => scale.normalize(value),
            Scale::Linear(scale) => scale.normalize(value),
            Scale::Log(scale) => scale.normalize(value),
        }
    }

    fn ticks(&self) -> Option<&[f64]> {
        match self {
            Scale::Category(_) => None,
            Scale::Linear(scale) => Some(&scale.ticks),
            Scale::Log(scale) => Some(&scale.ticks),
        }
    }

    fn positions(&self, plot: Plot, is_x: bool) -> Vec<(f64, f64)> {
        match self {
            Scale::Category(scale) => (0..scale.len())
                .map(|index| {
                    let value = index as f64;
                    let normalized = scale.normalize(value);
                    let coordinate = if is_x {
                        plot.x(normalized)
                    } else {
                        plot.y(normalized)
                    };
                    (value, coordinate)
                })
                .collect(),
            Scale::Linear(_) | Scale::Log(_) => self
                .ticks()
                .expect("interval scale ticks")
                .iter()
                .map(|value| {
                    let coordinate = if is_x {
                        plot.x(self.normalize(*value))
                    } else {
                        plot.y(self.normalize(*value))
                    };
                    (*value, coordinate)
                })
                .collect(),
        }
    }

    fn is_category(&self) -> bool {
        matches!(self, Scale::Category(_))
    }

    fn label(&self, value: f64, categories: &[String]) -> String {
        match self {
            Scale::Category(_) => categories
                .get(value.max(0.0) as usize)
                .cloned()
                .unwrap_or_default(),
            Scale::Linear(scale) => scale.label(value),
            Scale::Log(scale) => scale.label(value),
        }
    }
}

/// Index-based resolution of the `gridId` / `xAxisId` / `yAxisId` bindings.
///
/// ECharts resolves component ids through `ecModel.getComponent(type, id)`
/// and falls back to the index form (`coord/cartesian/Grid.ts`,
/// `findAxisModels`). Matrix options label their dozens of axes and grids with
/// ids, so the id form is the primary one there.
struct AxisBinding {
    x_grid: Vec<usize>,
    y_grid: Vec<usize>,
    series_x: Vec<usize>,
    series_y: Vec<usize>,
}

impl AxisBinding {
    fn new(option: &EChartsOption) -> Self {
        let grids = option.grids();
        let grid_of = |grid_id: Option<&str>, grid_index: Option<usize>| -> usize {
            if let Some(id) = grid_id
                && let Some(index) = grids.iter().position(|grid| grid.id.as_deref() == Some(id))
            {
                return index;
            }
            grid_index.unwrap_or(0)
        };
        let axis_of = |axis_id: Option<&str>, axis_index: Option<usize>, axes: &[Axis]| -> usize {
            if let Some(id) = axis_id
                && let Some(index) = axes.iter().position(|axis| axis.id.as_deref() == Some(id))
            {
                return index;
            }
            axis_index.unwrap_or(0)
        };
        let mut x_grid: Vec<usize> = option
            .x_axes()
            .iter()
            .map(|axis| grid_of(axis.grid_id.as_deref(), axis.grid_index))
            .collect();
        let mut y_grid: Vec<usize> = option
            .y_axes()
            .iter()
            .map(|axis| grid_of(axis.grid_id.as_deref(), axis.grid_index))
            .collect();
        // The layout passes one placeholder axis when the option has none.
        if x_grid.is_empty() {
            x_grid.push(0);
        }
        if y_grid.is_empty() {
            y_grid.push(0);
        }
        let series_x = option
            .series
            .iter()
            .map(|series| {
                axis_of(
                    series.x_axis_id.as_deref(),
                    series.x_axis_index,
                    option.x_axes(),
                )
            })
            .collect();
        let series_y = option
            .series
            .iter()
            .map(|series| {
                axis_of(
                    series.y_axis_id.as_deref(),
                    series.y_axis_index,
                    option.y_axes(),
                )
            })
            .collect();
        Self {
            x_grid,
            y_grid,
            series_x,
            series_y,
        }
    }
}

/// `Grid.ts#prepareOuterBounds` with `outerBoundsMode: 'auto'`: the
/// `grid.outerBounds` box (default `{left:0, right:0, top:0, bottom:0}`),
/// resolved against the viewport with missing sides treated as `0`
/// (`util/layout.ts#getLayoutRect`).
fn resolve_outer_bounds(grid: Option<&Grid>, viewport: Viewport) -> Plot {
    let bounds = grid.and_then(|grid| grid.outer_bounds.as_deref());
    let side = |position: Option<Position>, size: f64| match position {
        Some(position) => position.resolve(size),
        None => 0.0,
    };
    let left = side(bounds.and_then(|bounds| bounds.left), viewport.width);
    let right = side(bounds.and_then(|bounds| bounds.right), viewport.width);
    let top = side(bounds.and_then(|bounds| bounds.top), viewport.height);
    let bottom = side(bounds.and_then(|bounds| bounds.bottom), viewport.height);
    let width = bounds
        .and_then(|bounds| bounds.width)
        .map(|length| length.resolve(viewport.width));
    let height = bounds
        .and_then(|bounds| bounds.height)
        .map(|length| length.resolve(viewport.height));
    Plot {
        left,
        top,
        width: width.unwrap_or((viewport.width - left - right).max(1.0)),
        height: height.unwrap_or((viewport.height - top - bottom).max(1.0)),
    }
}

/// `util/number.ts#parsePositionSizeOption`: a number (px) or a percentage
/// of `base` (the original grid dimension).
fn parse_clamp_option(value: Option<&Value>, base: f64, default: f64) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(default),
        Some(Value::String(text)) => {
            let text = text.trim();
            match text.strip_suffix('%') {
                Some(percent) => percent
                    .trim()
                    .parse::<f64>()
                    .map(|value| value / 100.0 * base)
                    .unwrap_or(default),
                None => text.parse::<f64>().unwrap_or(default),
            }
        }
        _ => default,
    }
}

fn resolve_plot(grid: Option<&Grid>, viewport: Viewport) -> Plot {
    resolve_plot_in(
        grid,
        Plot {
            left: 0.0,
            top: 0.0,
            width: viewport.width,
            height: viewport.height,
        },
    )
}

/// Resolve a grid inside a reference container (`getLayoutRect`).
///
/// A `grid` whose `coordinateSystem` is `"matrix"` uses its matrix cell rect
/// as the container (`createBoxLayoutReference`), so every length and the
/// `"center"` keyword resolve against that cell rather than the viewport.
fn resolve_plot_in(grid: Option<&Grid>, container: Plot) -> Plot {
    let width = container.width;
    let height = container.height;
    let width_spec = grid
        .and_then(|grid| grid.width)
        .map(|length| length.resolve(width));
    let height_spec = grid
        .and_then(|grid| grid.height)
        .map(|length| length.resolve(height));
    // `getLayoutRect` (`src/util/layout.ts`): `left: "center"` centers a grid
    // with an explicit width; plain lengths resolve against the container, and a
    // missing `left` is derived from `right` when both `right` and `width` are
    // known (the Anscombe quartet uses `right: "7%"` with `width: "38%"`).
    let left = match grid.and_then(|grid| grid.left) {
        Some(Position::Center) => (width - width_spec.unwrap_or(width)).max(0.0) / 2.0,
        Some(position) => position.resolve(width),
        None => match (grid.and_then(|grid| grid.right), width_spec) {
            (Some(right), Some(width_spec)) => (width - right.resolve(width) - width_spec).max(0.0),
            _ => width * 0.15,
        },
    };
    let right = match grid.and_then(|grid| grid.right) {
        Some(Position::Center) => (width - width_spec.unwrap_or(width)).max(0.0) / 2.0,
        Some(position) => position.resolve(width),
        None => match (grid.and_then(|grid| grid.left), width_spec) {
            (Some(left), Some(width_spec)) => (width - left.resolve(width) - width_spec).max(0.0),
            _ => width * 0.10,
        },
    };
    let top = match grid.and_then(|grid| grid.top) {
        Some(Position::Center) => (height - height_spec.unwrap_or(height)).max(0.0) / 2.0,
        Some(position) => position.resolve(height),
        None => match (grid.and_then(|grid| grid.bottom), height_spec) {
            (Some(bottom), Some(height_spec)) => {
                (height - bottom.resolve(height) - height_spec).max(0.0)
            }
            _ => 65.0,
        },
    };
    let bottom = match grid.and_then(|grid| grid.bottom) {
        Some(Position::Center) => (height - height_spec.unwrap_or(height)).max(0.0) / 2.0,
        Some(position) => position.resolve(height),
        None => match (grid.and_then(|grid| grid.top), height_spec) {
            (Some(top), Some(height_spec)) => (height - top.resolve(height) - height_spec).max(0.0),
            _ => 80.0,
        },
    };

    let width = width_spec.unwrap_or((width - left - right).max(1.0));
    let height = height_spec.unwrap_or((height - top - bottom).max(1.0));

    Plot {
        left: container.left + left,
        top: container.top + top,
        width: width.max(1.0),
        height: height.max(1.0),
    }
}

/// Whether the option describes a polar chart.
///
/// ECharts selects the polar coordinate system through the series
/// `coordinateSystem: "polar"` (`coord/polar/polarCreator.ts#create`).
fn uses_polar(option: &EChartsOption) -> bool {
    option
        .series
        .iter()
        .any(|series| series.coordinate_system.as_deref() == Some("polar"))
        || (option.polar.is_some() && (option.angle_axis.is_some() || option.radius_axis.is_some()))
}

/// Resolved polar geometry in CSS pixels.
///
/// Semantics: `coord/polar/polarCreator.ts#resizePolar` (center as a percentage
/// of the viewport, `size = min(width, height) / 2`, a scalar `radius` becomes
/// `[0, radius]`) and `setAxis` (angle extent and `clockwise` inversion).
#[derive(Debug, Clone, Copy)]
struct PolarGeometry {
    cx: f64,
    cy: f64,
    r0: f64,
    r1: f64,
    radius_inverse: bool,
    angle_start: f64,
    angle_end: f64,
}

impl PolarGeometry {
    /// Radius extent in pixels, reversed when the radius axis is inverted.
    fn radius_extent(&self) -> (f64, f64) {
        if self.radius_inverse {
            (self.r1, self.r0)
        } else {
            (self.r0, self.r1)
        }
    }

    fn radius_pixel(&self, scale: &Scale, value: f64) -> f64 {
        let (start, end) = self.radius_extent();
        start + scale.normalize(value) * (end - start)
    }

    fn angle_degrees(&self, scale: &Scale, value: f64) -> f64 {
        self.angle_start + scale.normalize(value) * (self.angle_end - self.angle_start)
    }

    fn point_radius_angle(&self, radius: f64, degrees: f64) -> (f64, f64) {
        let radians = degrees.to_radians();
        (
            self.cx + radians.cos() * radius,
            // `Polar.ts#coordToPoint` inverts y.
            self.cy - radians.sin() * radius,
        )
    }

    fn point(&self, radius_scale: &Scale, angle_scale: &Scale, r: f64, a: f64) -> (f64, f64) {
        self.point_radius_angle(
            self.radius_pixel(radius_scale, r),
            self.angle_degrees(angle_scale, a),
        )
    }
}

fn resolve_polar(option: &EChartsOption, viewport: Viewport) -> PolarGeometry {
    let (cx, cy) = match option.polar.as_ref().and_then(|polar| polar.center) {
        Some(center) => (
            center[0].resolve(viewport.width),
            center[1].resolve(viewport.height),
        ),
        None => (viewport.width / 2.0, viewport.height / 2.0),
    };
    let size = viewport.width.min(viewport.height) / 2.0;
    let (r0, r1) = match option
        .polar
        .as_ref()
        .and_then(|polar| polar.radius.as_ref())
    {
        // `PolarModel.defaultOption.radius = '80%'`.
        None => (0.0, size * 0.8),
        Some(Radius::One(radius)) => (0.0, radius.resolve(size)),
        Some(Radius::Pair(radii)) => {
            let first = radii
                .first()
                .map(|radius| radius.resolve(size))
                .unwrap_or(0.0);
            let second = radii
                .get(1)
                .map(|radius| radius.resolve(size))
                .unwrap_or(first);
            (first, second)
        }
    };
    let radius_inverse = option
        .radius_axis()
        .and_then(|axis| axis.inverse)
        .unwrap_or(false);
    let angle_axis = option.angle_axis();
    let clockwise = angle_axis.and_then(|axis| axis.clockwise).unwrap_or(true);
    let angle_inverse = angle_axis.and_then(|axis| axis.inverse).unwrap_or(false) != clockwise;
    // `component/polar/install.ts` sets `startAngle: 90` by default.
    let angle_start = angle_axis.and_then(|axis| axis.start_angle).unwrap_or(90.0);
    let angle_end = angle_axis
        .and_then(|axis| axis.end_angle)
        .unwrap_or(angle_start + if angle_inverse { -360.0 } else { 360.0 });

    PolarGeometry {
        cx,
        cy,
        r0,
        r1,
        radius_inverse,
        angle_start,
        angle_end,
    }
}

/// Default axis type (`coord/axisModelCreator.ts#getAxisType`): `type` when
/// given, otherwise `category` only when the axis declares `data`, else
/// `value`.
fn default_axis_type(axis: Option<&Axis>) -> AxisType {
    axis.and_then(|axis| axis.axis_type).unwrap_or_else(|| {
        if axis.is_some_and(|axis| !axis.data.is_empty()) {
            AxisType::Category
        } else {
            AxisType::Value
        }
    })
}

/// Build a polar axis scale (`coord/axisHelper.ts#niceScaleExtent`).
fn build_polar_scale(
    axis: Option<&Axis>,
    data_min: f64,
    data_max: f64,
    default_split: f64,
) -> Scale {
    let axis_type = default_axis_type(axis);
    let split_number = axis
        .and_then(|axis| axis.split_number)
        .filter(|number| *number >= 1.0)
        .unwrap_or(default_split);
    match axis_type {
        AxisType::Category => {
            let categories = axis
                .map(|axis| axis.data.iter().map(value_label).collect())
                .unwrap_or_default();
            Scale::Category(CategoryScale::new(
                categories,
                match axis.and_then(|axis| axis.boundary_gap) {
                    Some(BoundaryGap::Bool(value)) => value,
                    _ => true,
                },
            ))
        }
        AxisType::Log => Scale::Log(LogScale::new(
            data_min,
            data_max,
            axis.and_then(|axis| axis.min),
            axis.and_then(|axis| axis.max),
            split_number,
            axis.and_then(|axis| axis.log_base).unwrap_or(10.0),
        )),
        _ => Scale::Linear(LinearScale::with_interval(
            data_min,
            data_max,
            axis.and_then(|axis| axis.min),
            axis.and_then(|axis| axis.max),
            split_number,
            !axis.and_then(|axis| axis.scale).unwrap_or(false),
            axis.and_then(|axis| axis.explicit_interval()),
        )),
    }
}

/// Data extent of one polar dimension (`0 = radius`, `1 = angle`).
fn polar_data_extent(option: &EChartsOption, dimension: usize) -> (f64, f64) {
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    for series in &option.series {
        if series.coordinate_system.as_deref() != Some("polar") {
            continue;
        }
        for item in series.data.iter().flatten() {
            let Some(value) = item.pair(dimension) else {
                continue;
            };
            min = min.min(value);
            max = max.max(value);
        }
    }
    if !min.is_finite() || !max.is_finite() {
        (0.0, 1.0)
    } else {
        (min, max)
    }
}

fn axis_show(value: Option<echan_model::ShowOrAuto>, default: bool) -> bool {
    match value {
        Some(echan_model::ShowOrAuto::Bool(value)) => value,
        Some(echan_model::ShowOrAuto::Auto) | None => default,
    }
}

/// `Axis.show` (default `true`): a hidden axis paints nothing, but its scale and
/// the grid extent stay unchanged (`coord/axisDefault.ts`,
/// `CartesianAxisView#render` → `shouldAxisShow`).
fn axis_visible(axis: Option<&Axis>) -> bool {
    axis.and_then(|axis| axis.show).unwrap_or(true)
}

/// Whether an axis paints labels (`axisDefault.ts`: `axisLabel.show` is true).
/// `containLabel` only reserves space for labels that are actually drawn.
fn axis_labels_visible(axis: Option<&Axis>) -> bool {
    axis.and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.show)
        .unwrap_or(true)
}

/// Draw every `pie` series: sectors, outer labels, and their guide lines.
///
/// Geometry comes from [`crate::pie`]; this function only maps the option
/// document onto scene commands. Colours follow `colorBy: 'data'` (the pie
/// default): each data item takes the next palette entry unless an
/// `itemStyle.color` overrides it.
fn draw_pie(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    for (series_index, series) in option.series.iter().enumerate() {
        if series.kind() != "pie" {
            continue;
        }
        let geometry = crate::pie::resolve_geometry(series, viewport);
        let sectors = crate::pie::sector_layouts(series, &geometry);
        let clockwise = series.clockwise.unwrap_or(true);
        let color_by_data = series.color_by.as_deref() != Some("series");
        let series_fallback = series_color(series, theme, series_index, option.color.as_deref());
        let item_style = series.item_style.as_ref();
        let border_color = item_style.and_then(|style| style.border_color.clone());
        let border_width = item_style
            .and_then(|style| style.border_width)
            .unwrap_or(1.0);
        let opacity = item_style.and_then(|style| style.opacity);

        for sector in &sectors {
            let color = if color_by_data {
                data_color(option, theme, series, sector.index)
            } else {
                series_fallback.clone()
            };
            let fill = item_style
                .and_then(|style| style.color.clone())
                .unwrap_or(color);
            let corner = crate::pie::corner_radii(series, sector);
            let path = crate::pie::sector_path(&geometry, sector, clockwise, corner);
            if path.is_empty() {
                continue;
            }
            scene.push(SceneCommand::Path {
                d: path,
                fill: Some(fill),
                fill_opacity: opacity,
                stroke: border_color.clone(),
                stroke_width: if border_color.is_some() {
                    border_width
                } else {
                    0.0
                },
                stroke_dash: None,
            });
        }

        let label_font_size = series
            .label
            .as_ref()
            .and_then(|label| label.font_size)
            .unwrap_or(theme.font_size as f64);
        let placements = crate::pie::place_labels(
            series,
            &sectors,
            &geometry,
            viewport,
            label_font_size,
            series.name.as_deref().unwrap_or(""),
            theme,
            measurer,
        );
        // zrender's automatic "outside" text style (`Element#getOutsideFill` /
        // `getOutsideStroke`): a dark/light label fill plus a background-coloured
        // halo of 2px, unless the option sets `label.color` explicitly.
        let label_color = series.label.as_ref().and_then(|label| label.color.clone());
        let outside_fill = label_color
            .clone()
            .unwrap_or_else(|| theme.label_color.clone());
        let outside_stroke = if label_color.is_some() {
            None
        } else {
            Some(outside_label_stroke(theme))
        };
        let label_weight = series
            .label
            .as_ref()
            .and_then(|label| label.font_weight.clone());
        let line_style = series
            .label_line
            .as_ref()
            .and_then(|line| line.line_style.as_ref());
        let line_width = line_style.and_then(|style| style.width).unwrap_or(1.0);
        let line_dash = line_style
            .and_then(|style| style.line_type)
            .and_then(dash_pattern);

        for placement in placements.into_iter().flatten() {
            let color = if color_by_data {
                data_color(option, theme, series, placement.sector_index)
            } else {
                series_fallback.clone()
            };
            if let Some(points) = placement.line {
                scene.push(SceneCommand::Polyline {
                    points: points.to_vec(),
                    stroke: Some(
                        line_style
                            .and_then(|style| style.color.clone())
                            .unwrap_or(color),
                    ),
                    stroke_width: line_width,
                    stroke_dash: line_dash.clone(),
                });
            }
            scene.push(SceneCommand::Text {
                x: placement.x,
                y: placement.y,
                text: placement.text,
                fill: outside_fill.clone(),
                fill_opacity: None,
                stroke: outside_stroke.clone(),
                stroke_width: if outside_stroke.is_some() { 2.0 } else { 0.0 },
                stroke_opacity: None,
                font_size: label_font_size,
                font_weight: label_weight.clone(),
                anchor: placement.anchor,
                baseline: TextBaseline::Central,
                rotate: placement.rotate,
            });
        }
    }
}

/// Draw every `gauge` series.
///
/// Geometry and defaults live in [`crate::gauge`]; this function only merges the
/// per-series commands into one scene, ordering them by zrender's `z2`
/// (`GaugeView.ts`), which is stable for equal values.
fn draw_gauge(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    let mut commands = Vec::new();
    for series in &option.series {
        if series.kind() != "gauge" {
            continue;
        }
        commands.extend(crate::gauge::gauge_commands(
            series, option, theme, viewport, measurer,
        ));
    }
    crate::gauge::sort_commands(&mut commands);
    for (_, command) in commands {
        scene.push(command);
    }
}

/// Colour for one pie data item (`colorBy: 'data'`).
fn data_color(option: &EChartsOption, theme: &Theme, series: &Series, data_index: usize) -> String {
    if let Some(color) = series
        .data
        .get(data_index)
        .and_then(|item| item.as_ref())
        .and_then(DataItem::color)
    {
        return color;
    }
    option
        .color
        .as_ref()
        .filter(|palette| !palette.is_empty())
        .map(|palette| palette[data_index % palette.len()].clone())
        .unwrap_or_else(|| theme.series_color(data_index).to_string())
}

/// The halo colour zrender gives labels that sit outside their element
/// (`Element#getOutsideStroke`): the canvas background, blended against black in
/// dark mode. A transparent canvas falls back to white.
fn outside_label_stroke(theme: &Theme) -> String {
    if is_dark_background(&theme.background) {
        "rgba(0,0,0,1)".to_string()
    } else {
        "rgba(255,255,255,1)".to_string()
    }
}

/// zrender `isDarkMode` (`src/Element.ts`, `DARK_MODE_THRESHOLD = 0.4`).
fn is_dark_background(background: &str) -> bool {
    let hex = background.trim();
    let Some(hex) = hex.strip_prefix('#') else {
        return false;
    };
    let expanded = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => hex.to_string(),
        _ => return false,
    };
    let parse = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&expanded[range], 16).unwrap_or(255) as f64 / 255.0
    };
    let (r, g, b) = (parse(0..2), parse(2..4), parse(4..6));
    // `util/color.ts#lum` on the sRGB channels.
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    lum < 0.4
}

fn dash_pattern(line_type: LineType) -> Option<Vec<f64>> {
    match line_type {
        LineType::Solid => None,
        LineType::Dashed => Some(vec![4.0, 2.0]),
        LineType::Dotted => Some(vec![1.0, 2.0]),
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_polar(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    let geometry = resolve_polar(option, viewport);
    let angle_axis = option.angle_axis();
    let radius_axis = option.radius_axis();

    let (radius_min, radius_max) = polar_data_extent(option, 0);
    let (angle_min, angle_max) = polar_data_extent(option, 1);
    let radius_scale = build_polar_scale(radius_axis, radius_min, radius_max, 5.0);
    let angle_scale = build_polar_scale(angle_axis, angle_min, angle_max, 12.0);

    draw_polar_axes(
        scene,
        &geometry,
        &radius_scale,
        &angle_scale,
        radius_axis,
        angle_axis,
        theme,
        measurer,
    );

    for (index, series) in option.series.iter().enumerate() {
        if series.coordinate_system.as_deref() != Some("polar") {
            continue;
        }
        let color = series_color(series, theme, index, option.color.as_deref());
        match series.kind() {
            "line" => draw_polar_line(
                scene,
                series,
                &color,
                &geometry,
                &radius_scale,
                &angle_scale,
            ),
            "scatter" => draw_polar_scatter(
                scene,
                series,
                &color,
                &geometry,
                &radius_scale,
                &angle_scale,
            ),
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_polar_axes(
    scene: &mut ChartScene,
    geometry: &PolarGeometry,
    radius_scale: &Scale,
    angle_scale: &Scale,
    radius_axis: Option<&Axis>,
    angle_axis: Option<&Axis>,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    // A hidden polar axis paints nothing (`RadiusAxisView`/`AngleAxisView`
    // return early on `!axisModel.get('show')`), but its scale still drives the
    // series geometry.
    let show_radius_axis = axis_visible(radius_axis);
    let show_angle_axis = axis_visible(angle_axis);
    let radius_ticks = polar_ticks(radius_scale);
    let mut angle_ticks = polar_ticks(angle_scale);
    // `AngleAxisView.fixAngleOverlap`: the last tick coincides with the first
    // when the sweep is a full circle.
    if angle_ticks.len() >= 2 {
        let first = geometry.angle_degrees(angle_scale, angle_ticks[0]);
        let last = geometry.angle_degrees(angle_scale, *angle_ticks.last().unwrap());
        if ((first - last).abs() - 360.0).abs() < 1e-4 {
            angle_ticks.pop();
        }
    }
    let angle_ticks: Vec<f64> = angle_ticks;

    // --- radius axis split lines (concentric circles) ---------------------
    let radius_split = radius_axis.and_then(|axis| axis.split_line.as_ref());
    if show_radius_axis && radius_split.and_then(|split| split.show).unwrap_or(true) {
        let style = radius_split.and_then(|split| split.line_style.as_ref());
        let color = style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.split_line.clone());
        let width = style.and_then(|style| style.width).unwrap_or(1.0);
        let dash = line_dash(style.and_then(|style| style.line_type));
        for tick in &radius_ticks {
            let radius = geometry.radius_pixel(radius_scale, *tick);
            if radius <= 0.0 {
                continue;
            }
            scene.push(SceneCommand::Circle {
                cx: geometry.cx,
                cy: geometry.cy,
                r: radius,
                fill: None,
                fill_opacity: None,
                stroke: Some(color.clone()),
                stroke_width: width,
                // Circles are drawn as `<circle>` by the painter; the dash
                // pattern matters for deck split lines.
                // (SceneCommand has no circle dash field; solid is the default
                // here and matches the captured reference.)
            });
        }
        let _ = dash;
    }

    // --- angle axis labels -------------------------------------------------
    let angle_font_size = angle_axis
        .and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.font_size)
        .unwrap_or(theme.font_size as f64);
    let angle_label_color = angle_axis
        .and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.color.clone())
        .unwrap_or_else(|| theme.axis_label.clone());
    let angle_margin = angle_axis
        .and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.margin)
        .unwrap_or(8.0);
    let show_angle_labels = angle_axis
        .and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.show)
        .unwrap_or(true);
    let angle_categories: &[String] = match angle_scale {
        Scale::Category(scale) => &scale.categories,
        _ => &[],
    };
    if show_angle_axis && show_angle_labels {
        for tick in &angle_ticks {
            let text = axis_label_text(angle_scale, *tick, angle_categories, angle_axis);
            if text.is_empty() {
                continue;
            }
            let degrees = geometry.angle_degrees(angle_scale, *tick);
            let (x, mut y) = geometry.point_radius_angle(geometry.r1 + angle_margin, degrees);
            let half = geometry.r1.max(1e-9);
            let anchor = if (x - geometry.cx).abs() / half < 0.3 {
                Anchor::Middle
            } else if x > geometry.cx {
                Anchor::Start
            } else {
                Anchor::End
            };
            // ECharts aligns the label box against the tick point
            // (`axisBuilder.ts#makeAxisLabel`): labels above/below the centre
            // are bottom/top aligned, which shifts their central baseline by
            // half a line height.
            if (y - geometry.cy).abs() / half >= 0.3 {
                if y > geometry.cy {
                    y += angle_font_size / 2.0;
                } else {
                    y -= angle_font_size / 2.0;
                }
            }
            scene.push(SceneCommand::text(
                x,
                y,
                text,
                angle_label_color.clone(),
                angle_font_size,
                anchor,
                TextBaseline::Central,
                0.0,
            ));
        }
    }

    // --- angle axis ticks --------------------------------------------------
    let angle_tick = angle_axis.and_then(|axis| axis.axis_tick.as_ref());
    if show_angle_axis && axis_show(angle_tick.and_then(|tick| tick.show), true) {
        let length = angle_tick.and_then(|tick| tick.length).unwrap_or(5.0);
        let inside = angle_tick.and_then(|tick| tick.inside).unwrap_or(false);
        let color = angle_tick
            .and_then(|tick| tick.line_style.as_ref())
            .and_then(|style| style.color.clone())
            .or_else(|| {
                angle_axis
                    .and_then(|axis| axis.axis_line.as_ref())
                    .and_then(|line| line.line_style.as_ref())
                    .and_then(|style| style.color.clone())
            })
            .unwrap_or_else(|| theme.axis_line.clone());
        for tick in &angle_ticks {
            let degrees = geometry.angle_degrees(angle_scale, *tick);
            let (outer, inner) = if inside {
                (
                    geometry.point_radius_angle(geometry.r1, degrees),
                    geometry.point_radius_angle(geometry.r1 - length, degrees),
                )
            } else {
                (
                    geometry.point_radius_angle(geometry.r1 + length, degrees),
                    geometry.point_radius_angle(geometry.r1, degrees),
                )
            };
            scene.push(SceneCommand::Path {
                d: format!(
                    "M{} {}L{} {}",
                    num(outer.0),
                    num(outer.1),
                    num(inner.0),
                    num(inner.1)
                ),
                fill: None,
                fill_opacity: None,
                stroke: Some(color.clone()),
                stroke_width: 1.0,
                stroke_dash: None,
            });
        }
    }

    // --- angle axis split lines -------------------------------------------
    let angle_split = angle_axis.and_then(|axis| axis.split_line.as_ref());
    if show_angle_axis && angle_split.and_then(|split| split.show).unwrap_or(true) {
        let style = angle_split.and_then(|split| split.line_style.as_ref());
        let color = style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.split_line.clone());
        let width = style.and_then(|style| style.width).unwrap_or(1.0);
        let dash = line_dash(style.and_then(|style| style.line_type));
        for tick in &angle_ticks {
            let degrees = geometry.angle_degrees(angle_scale, *tick);
            let (outer, inner) = (
                geometry.point_radius_angle(geometry.r1, degrees),
                geometry.point_radius_angle(geometry.r0, degrees),
            );
            scene.push(SceneCommand::Path {
                d: format!(
                    "M{} {}L{} {}",
                    num(outer.0),
                    num(outer.1),
                    num(inner.0),
                    num(inner.1)
                ),
                fill: None,
                fill_opacity: None,
                stroke: Some(color.clone()),
                stroke_width: width,
                stroke_dash: dash.clone(),
            });
        }
    }

    // --- radius axis line --------------------------------------------------
    let angle_radians = geometry.angle_start.to_radians();
    let rotate = |x: f64, y: f64| {
        (
            geometry.cx + x * angle_radians.cos() - y * angle_radians.sin(),
            geometry.cy + x * angle_radians.sin() + y * angle_radians.cos(),
        )
    };
    let radius_axis_line = radius_axis.and_then(|axis| axis.axis_line.as_ref());
    let radius_line_style = radius_axis_line.and_then(|line| line.line_style.as_ref());
    let radius_line_color = radius_line_style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.axis_line.clone());
    let radius_line_width = radius_line_style
        .and_then(|style| style.width)
        .unwrap_or(1.0);
    if show_radius_axis && axis_show(radius_axis_line.and_then(|line| line.show), true) {
        let (start, end) = geometry.radius_extent();
        let (x1, y1) = rotate(start, 0.0);
        let (x2, y2) = rotate(end, 0.0);
        let (x1, y1, x2, y2) = crisp_segment(x1, y1, x2, y2, radius_line_width);
        scene.push(SceneCommand::Path {
            d: format!("M{} {}L{} {}", num(x1), num(y1), num(x2), num(y2)),
            fill: None,
            fill_opacity: None,
            stroke: Some(radius_line_color.clone()),
            stroke_width: radius_line_width,
            stroke_dash: line_dash(radius_line_style.and_then(|style| style.line_type)),
        });
    }

    // --- radius axis name --------------------------------------------------
    if show_radius_axis
        && let Some(axis) = radius_axis
        && let Some(name) = axis.name.as_deref()
        && !name.is_empty()
    {
        let style = axis.name_text_style.as_ref();
        let font_size = style.and_then(|style| style.font_size).unwrap_or(12.0);
        let color = style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.text_color_secondary.clone());
        let gap = axis.name_gap.unwrap_or(15.0);
        let (_, extent_end) = geometry.radius_extent();
        let (x, y, anchor) = match axis.name_location.unwrap_or(echan_model::NameLocation::End) {
            echan_model::NameLocation::End => {
                let (x, y) = rotate(extent_end + gap, 0.0);
                (x, y, Anchor::End)
            }
            echan_model::NameLocation::Start => {
                let (start, _) = geometry.radius_extent();
                let (x, y) = rotate(start - gap, 0.0);
                (x, y, Anchor::Start)
            }
            echan_model::NameLocation::Middle => {
                let (start, end) = geometry.radius_extent();
                let (x, y) = rotate((start + end) / 2.0, -gap);
                (x, y, Anchor::Middle)
            }
        };
        scene.push(SceneCommand::text(
            x,
            y,
            name.to_string(),
            color,
            font_size,
            anchor,
            TextBaseline::Central,
            0.0,
        ));
    }

    // --- angle axis line (circle for a full sweep) ------------------------
    let angle_line = angle_axis.and_then(|axis| axis.axis_line.as_ref());
    let angle_line_style = angle_line.and_then(|line| line.line_style.as_ref());
    if show_angle_axis
        && axis_show(angle_line.and_then(|line| line.show), true)
        && (geometry.angle_end - geometry.angle_start).abs() >= 359.999
    {
        scene.push(SceneCommand::Circle {
            cx: geometry.cx,
            cy: geometry.cy,
            r: geometry.r1,
            fill: None,
            fill_opacity: None,
            stroke: Some(
                angle_line_style
                    .and_then(|style| style.color.clone())
                    .unwrap_or_else(|| theme.axis_line.clone()),
            ),
            stroke_width: angle_line_style
                .and_then(|style| style.width)
                .unwrap_or(1.0),
        });
    }

    // --- radius axis ticks -------------------------------------------------
    let radius_tick = radius_axis.and_then(|axis| axis.axis_tick.as_ref());
    if show_radius_axis && axis_show(radius_tick.and_then(|tick| tick.show), true) {
        let length = radius_tick.and_then(|tick| tick.length).unwrap_or(5.0);
        let inside = radius_tick.and_then(|tick| tick.inside).unwrap_or(false);
        let color = radius_tick
            .and_then(|tick| tick.line_style.as_ref())
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.axis_line.clone());
        let direction = if inside { length } else { -length };
        for tick in &radius_ticks {
            let coordinate = geometry.radius_pixel(radius_scale, *tick);
            let (x1, y1) = rotate(coordinate, 0.0);
            let (x2, y2) = rotate(coordinate, direction);
            let (x1, y1, x2, y2) = crisp_segment(x1, y1, x2, y2, 1.0);
            scene.push(SceneCommand::Path {
                d: format!("M{} {}L{} {}", num(x1), num(y1), num(x2), num(y2)),
                fill: None,
                fill_opacity: None,
                stroke: Some(color.clone()),
                stroke_width: 1.0,
                stroke_dash: None,
            });
        }
    }

    // --- radius axis labels ------------------------------------------------
    let show_radius_labels = radius_axis
        .and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.show)
        .unwrap_or(true);
    if show_radius_axis && show_radius_labels {
        let font_size = radius_axis
            .and_then(|axis| axis.axis_label.as_ref())
            .and_then(|label| label.font_size)
            .unwrap_or(theme.font_size as f64);
        let color = radius_axis
            .and_then(|axis| axis.axis_label.as_ref())
            .and_then(|label| label.color.clone())
            .unwrap_or_else(|| theme.axis_label.clone());
        let margin = radius_axis
            .and_then(|axis| axis.axis_label.as_ref())
            .and_then(|label| label.margin)
            .unwrap_or(8.0);
        for tick in &radius_ticks {
            let coordinate = geometry.radius_pixel(radius_scale, *tick);
            let text = axis_label_text(radius_scale, *tick, &[], radius_axis);
            let (x, y) = rotate(coordinate, -(margin + font_size / 2.0));
            scene.push(SceneCommand::text(
                x,
                y,
                text,
                color.clone(),
                font_size,
                Anchor::Middle,
                TextBaseline::Central,
                0.0,
            ));
        }
    }

    let _ = measurer;
}

/// Tick values for a polar axis.
fn polar_ticks(scale: &Scale) -> Vec<f64> {
    match scale {
        Scale::Category(scale) => (0..scale.len()).map(|index| index as f64).collect(),
        Scale::Linear(scale) => scale.ticks.clone(),
        Scale::Log(scale) => scale.ticks.clone(),
    }
}

/// Snap the constant coordinate of an axis-aligned segment to a half pixel
/// (`zrender` `subPixelOptimize`).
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

fn polar_points(
    series: &Series,
    geometry: &PolarGeometry,
    radius_scale: &Scale,
    angle_scale: &Scale,
) -> Vec<Option<(usize, f64, f64)>> {
    series
        .data
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let item = item.as_ref()?;
            let radius = item.pair(0)?;
            let angle = item.pair(1)?;
            let (x, y) = geometry.point(radius_scale, angle_scale, radius, angle);
            Some((index, x, y))
        })
        .collect()
}

fn draw_polar_line(
    scene: &mut ChartScene,
    series: &Series,
    color: &str,
    geometry: &PolarGeometry,
    radius_scale: &Scale,
    angle_scale: &Scale,
) {
    let points = polar_points(series, geometry, radius_scale, angle_scale);
    let segments = split_segments(&points, series.connect_nulls.unwrap_or(false));
    let line_style = series.line_style.as_ref();
    let stroke = line_style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| color.to_string());
    let width = line_style.and_then(|style| style.width).unwrap_or(2.0);
    let dash = line_dash(line_style.and_then(|style| style.line_type));
    for segment in &segments {
        if segment.len() < 2 {
            continue;
        }
        scene.push(SceneCommand::Path {
            d: path_from_points(segment, 0.0),
            fill: None,
            fill_opacity: None,
            stroke: Some(stroke.clone()),
            stroke_width: width,
            stroke_dash: dash.clone(),
        });
    }

    let symbol = series.symbol.as_deref().unwrap_or("emptyCircle");
    let show_symbol = series.show_symbol.unwrap_or(true)
        && symbol != "none"
        && series
            .symbol_size
            .map(|size| size.width() > 0.0)
            .unwrap_or(true);
    let symbol_size = series
        .symbol_size
        .unwrap_or(SymbolSize::Uniform(6.0))
        .width();
    let empty = symbol.starts_with("empty");
    if show_symbol {
        let fill = series
            .item_style
            .as_ref()
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| stroke.clone());
        for point in points.iter().flatten() {
            let (_, x, y) = *point;
            scene.push(SceneCommand::Circle {
                cx: x,
                cy: y,
                r: symbol_size / 2.0,
                fill: Some(if empty {
                    "#fff".to_string()
                } else {
                    fill.clone()
                }),
                fill_opacity: None,
                stroke: (empty || symbol != "circle").then(|| stroke.clone()),
                stroke_width: if empty { 2.0 } else { 0.0 },
            });
        }
    }
}

fn draw_polar_scatter(
    scene: &mut ChartScene,
    series: &Series,
    color: &str,
    geometry: &PolarGeometry,
    radius_scale: &Scale,
    angle_scale: &Scale,
) {
    let points = polar_points(series, geometry, radius_scale, angle_scale);
    let size = series
        .symbol_size
        .unwrap_or(SymbolSize::Uniform(10.0))
        .width();
    let style = series.item_style.as_ref();
    let opacity = style.and_then(|style| style.opacity).unwrap_or(0.8);
    let fill = style
        .and_then(|style| style.color.clone())
        .filter(|color| color != "transparent");
    let border = style.and_then(|style| style.border_color.clone());
    let border_width = style.and_then(|style| style.border_width).unwrap_or(0.0);
    if size <= 0.0 {
        return;
    }
    for point in points.iter().flatten() {
        let (_, x, y) = *point;
        let (circle_fill, circle_fill_opacity, circle_stroke, circle_width) = scatter_paint(
            fill.as_deref(),
            border.as_deref(),
            color,
            opacity,
            border_width,
        );
        scene.push(SceneCommand::Circle {
            cx: x,
            cy: y,
            r: size / 2.0,
            fill: circle_fill,
            fill_opacity: circle_fill_opacity,
            stroke: circle_stroke,
            stroke_width: circle_width,
        });
    }
}

fn scatter_paint(
    fill: Option<&str>,
    border: Option<&str>,
    color: &str,
    opacity: f64,
    border_width: f64,
) -> (Option<String>, Option<f64>, Option<String>, f64) {
    match (fill, border) {
        (Some(fill), Some(border)) => (
            Some(fill.to_string()),
            Some(opacity),
            Some(border.to_string()),
            border_width,
        ),
        (Some(fill), None) => (Some(fill.to_string()), Some(opacity), None, 0.0),
        (None, Some(border)) => (None, None, Some(border.to_string()), border_width),
        (None, None) => (Some(color.to_string()), Some(opacity), None, 0.0),
    }
}

fn collect_categories(
    axis: Option<&Axis>,
    option: &EChartsOption,
    series_axis: &[usize],
    axis_index: usize,
) -> Vec<String> {
    if let Some(axis) = axis
        && !axis.data.is_empty()
    {
        return axis.data.iter().map(value_label).collect();
    }
    let using: Vec<&Series> = option
        .series
        .iter()
        .enumerate()
        .filter(|(index, _)| series_axis.get(*index).copied().unwrap_or(0) == axis_index)
        .map(|(_, series)| series)
        .collect();
    let count = using
        .iter()
        .map(|series| series.data.len())
        .max()
        .unwrap_or(0);
    (0..count)
        .map(|index| {
            for series in &using {
                if let Some(Some(item)) = series.data.get(index)
                    && let Some(name) = item.name()
                {
                    return name.to_string();
                }
            }
            // ECharts' implicit category axis labels its indices.
            index.to_string()
        })
        .collect()
}

fn value_label(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        // `LegendModel` keys legend data objects by `name` (`{ name, icon,
        // itemStyle }`); series-data objects use `value`.
        serde_json::Value::Object(map) => map
            .get("name")
            .or_else(|| map.get("value"))
            .map(value_label)
            .unwrap_or_else(|| "-".to_string()),
        serde_json::Value::Null => "-".to_string(),
        other => other.to_string(),
    }
}

fn build_scale(
    axis_type: AxisType,
    axis: Option<&Axis>,
    categories: &[String],
    option: &EChartsOption,
    binding: &AxisBinding,
    is_x: bool,
    axis_index: usize,
) -> Scale {
    match axis_type {
        AxisType::Category => Scale::Category(CategoryScale::new(
            categories.to_vec(),
            match axis.and_then(|axis| axis.boundary_gap) {
                Some(BoundaryGap::Bool(value)) => value,
                _ => true,
            },
        )),
        // Time is diagnosed as P1 by `echan-core`; when it slips through, fall
        // back to the value scale rather than dropping the series silently.
        AxisType::Value | AxisType::Time => {
            let (min, max) = data_extent(option, binding, is_x, axis_index);
            let split_number = axis
                .and_then(|axis| axis.split_number)
                .filter(|number| *number >= 1.0)
                .unwrap_or(5.0);
            Scale::Linear(LinearScale::with_interval(
                min,
                max,
                axis.and_then(|axis| axis.min),
                axis.and_then(|axis| axis.max),
                split_number,
                !axis.and_then(|axis| axis.scale).unwrap_or(false),
                axis.and_then(|axis| axis.explicit_interval()),
            ))
        }
        AxisType::Log => {
            let (min, max) = data_extent(option, binding, is_x, axis_index);
            let split_number = axis
                .and_then(|axis| axis.split_number)
                .filter(|number| *number >= 1.0)
                .unwrap_or(5.0);
            Scale::Log(LogScale::new(
                min,
                max,
                axis.and_then(|axis| axis.min),
                axis.and_then(|axis| axis.max),
                split_number,
                axis.and_then(|axis| axis.log_base).unwrap_or(10.0),
            ))
        }
    }
}

/// Data extent of the cartesian dimension `is_x` over the series using
/// `axis_index`.
fn data_extent(
    option: &EChartsOption,
    binding: &AxisBinding,
    is_x: bool,
    axis_index: usize,
) -> (f64, f64) {
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    // Stacked series contribute their cumulative values to the value-axis
    // extent (`SeriesData#unionExtentFromData` reads `stackResultDimension`).
    let stacks = build_stacks(option, binding);
    let series_axis = if is_x {
        &binding.series_x
    } else {
        &binding.series_y
    };
    for (series_index, series) in option.series.iter().enumerate() {
        if series_axis.get(series_index).copied().unwrap_or(0) != axis_index {
            continue;
        }
        let candlestick = series.kind() == "candlestick";
        for (index, item) in series.data.iter().enumerate() {
            let Some(item) = item else { continue };
            if candlestick {
                if is_x {
                    // The category dimension comes from the data index.
                    min = min.min(index as f64);
                    max = max.max(index as f64);
                } else {
                    // `[open, close, lowest, highest]`: every component feeds
                    // the value extent (`candlestickLayout.ts`).
                    for component in 0..4 {
                        if let Some(value) = item.pair(component) {
                            min = min.min(value);
                            max = max.max(value);
                        }
                    }
                }
                continue;
            }
            let value = if is_x {
                item.pair(0).unwrap_or(index as f64)
            } else {
                match item.value() {
                    Some(value) => value,
                    None => continue,
                }
            };
            min = min.min(value);
            max = max.max(value);
            if !is_x
                && let Some(stack) = &stacks[series_index]
                && let Some(cumulative) = stack.cumulative.get(index).copied().flatten()
            {
                min = min.min(cumulative);
                max = max.max(cumulative);
            }
        }
        if let Some(mark_line) = &series.mark_line {
            for entry in &mark_line.data {
                match entry {
                    MarkLineEntry::Object(item) => {
                        let value = if is_x { item.x_axis } else { item.y_axis };
                        if let Some(value) = value {
                            min = min.min(value);
                            max = max.max(value);
                        }
                    }
                    // `[{ coord: [x, y] }, { coord: [x, y] }]` endpoints both
                    // contribute to the axis extent (`MarkLineView`).
                    MarkLineEntry::Between(pair) => {
                        for item in pair {
                            if let Some(value) = item
                                .coord
                                .as_ref()
                                .and_then(|coord| coord.get(usize::from(!is_x)))
                            {
                                min = min.min(*value);
                                max = max.max(*value);
                            }
                        }
                    }
                    MarkLineEntry::Pair(_) => {}
                }
            }
        }
    }
    if !min.is_finite() || !max.is_finite() {
        (0.0, 1.0)
    } else {
        (min, max)
    }
}

fn max_label_width(
    scale: &Scale,
    axis: Option<&Axis>,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) -> f64 {
    let empty = Vec::new();
    let categories: &[String] = match scale {
        Scale::Category(category) => &category.categories,
        Scale::Linear(_) | Scale::Log(_) => &empty,
    };
    let font_size = label_font_size(axis, theme);
    scale
        .positions(
            Plot {
                left: 0.0,
                top: 0.0,
                width: 100.0,
                height: 100.0,
            },
            true,
        )
        .iter()
        .map(|(value, _)| axis_label_text(scale, *value, categories, axis))
        .map(|text| measurer.measure(&text, font_size).0)
        .fold(0.0, f64::max)
}

fn max_label_height(
    scale: &Scale,
    axis: Option<&Axis>,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) -> f64 {
    let font_size = label_font_size(axis, theme);
    let rotate = axis
        .and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.rotate)
        .unwrap_or(0.0)
        .abs();
    if rotate == 0.0 {
        font_size
    } else {
        let width = max_label_width(scale, axis, theme, measurer);
        let radians = rotate.to_radians();
        (width * radians.sin()).abs() + measurer.line_height(font_size) * radians.cos().abs()
    }
}

fn label_font_size(axis: Option<&Axis>, theme: &Theme) -> f64 {
    axis.and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.font_size)
        .unwrap_or(theme.font_size as f64)
}

fn label_color(axis: Option<&Axis>, theme: &Theme) -> String {
    axis.and_then(|axis| axis.axis_label.as_ref())
        .and_then(|label| label.color.clone())
        .unwrap_or_else(|| theme.axis_label.clone())
}

fn axis_label_text(
    scale: &Scale,
    value: f64,
    categories: &[String],
    axis: Option<&Axis>,
) -> String {
    let default = scale.label(value, categories);
    match axis.and_then(|axis| axis.axis_label.as_ref()) {
        Some(label) => apply_formatter(label.formatter.as_deref(), &default, &default, ""),
        None => default,
    }
}

pub(crate) fn apply_formatter(
    template: Option<&str>,
    value: &str,
    name: &str,
    series_name: &str,
) -> String {
    let Some(template) = template else {
        return value.to_string();
    };
    if looks_like_javascript(template) {
        return value.to_string();
    }
    let mut out = template
        .replace("{value}", value)
        .replace("{c}", value)
        .replace("{b}", name)
        .replace("{a}", series_name);
    out = out.replace("{d}", "0%");
    // Unknown placeholders never reach here (echan-core warns); strip any
    // remaining braces so the literal does not leak into the chart.
    if out.contains('{') || out.contains('}') {
        return value.to_string();
    }
    if out.is_empty() && !template.is_empty() {
        return value.to_string();
    }
    out
}

fn looks_like_javascript(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("function") || trimmed.contains("=>")
}

/// zrender `lum(color, 0)` (`zrender/src/tool/color.ts`): perceived luminance
/// in `0..=1`, used by the contrast-label rules.
fn parse_lum(color: &str) -> f64 {
    let (red, green, blue, alpha) = match parse_color(color) {
        Some(channels) => channels,
        None => return 0.0,
    };
    (0.299 * red + 0.587 * green + 0.114 * blue) * alpha / 255.0
}

/// Parses a CSS colour string into `(red, green, blue, alpha)`.
///
/// Channels are in `0..=255` and alpha in `0..=1`. Supported spellings are
/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb(r,g,b)`, and `rgba(r,g,b,a)`.
/// Named CSS colours and the `transparent` keyword are not resolved here: the SVG
/// painter passes colour strings through to SVG, and the GPU painter handles
/// `transparent` itself.
pub fn parse_color(color: &str) -> Option<(f64, f64, f64, f64)> {
    let text = color.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let parse = |slice: &str| u8::from_str_radix(slice, 16).ok().map(f64::from);
        return match hex.len() {
            3 => {
                let mut chars = hex.chars();
                let mut channel = || {
                    let digit = chars.next()?.to_digit(16)? as f64;
                    Some(digit * 17.0)
                };
                Some((channel()?, channel()?, channel()?, 1.0))
            }
            4 => {
                let mut chars = hex.chars();
                let mut channel = || {
                    let digit = chars.next()?.to_digit(16)? as f64;
                    Some(digit * 17.0)
                };
                Some((channel()?, channel()?, channel()?, channel()? / 255.0))
            }
            6 => Some((
                parse(&hex[0..2])?,
                parse(&hex[2..4])?,
                parse(&hex[4..6])?,
                1.0,
            )),
            8 => Some((
                parse(&hex[0..2])?,
                parse(&hex[2..4])?,
                parse(&hex[4..6])?,
                parse(&hex[6..8])? / 255.0,
            )),
            _ => None,
        };
    }
    let lower = text.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<f64> = inner
        .split(',')
        .filter_map(|part| part.trim().parse::<f64>().ok())
        .collect();
    match parts.as_slice() {
        [red, green, blue] => Some((*red, *green, *blue, 1.0)),
        [red, green, blue, alpha] => Some((*red, *green, *blue, *alpha)),
        _ => None,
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

fn line_dash(line_type: Option<LineType>) -> Option<Vec<f64>> {
    match line_type {
        Some(LineType::Dashed) => Some(vec![4.0, 2.0]),
        Some(LineType::Dotted) => Some(vec![2.0, 2.0]),
        _ => None,
    }
}

/// zrender `subPixelOptimize` (`graphic/helper/subPixelOptimize.ts`): snap the
/// constant coordinate of an odd-width line onto a half-pixel edge.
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

fn tick_path(
    coordinate: f64,
    origin: f64,
    length: f64,
    inside: bool,
    is_x: bool,
    outward: f64,
) -> String {
    // A tick is a one-pixel line: only its constant coordinate is optimized.
    if is_x {
        let coordinate = crisp(coordinate, 1.0);
        let end = origin + if inside { -outward } else { outward } * length;
        format!(
            "M{} {}L{} {}",
            num(coordinate),
            num(origin),
            num(coordinate),
            num(end)
        )
    } else {
        let coordinate = crisp(coordinate, 1.0);
        let end = origin + if inside { -outward } else { outward } * length;
        format!(
            "M{} {}L{} {}",
            num(origin),
            num(coordinate),
            num(end),
            num(coordinate)
        )
    }
}

fn draw_split_area(
    scene: &mut ChartScene,
    scale: &Scale,
    axis: Option<&Axis>,
    is_x: bool,
    plot: &Plot,
    theme: &Theme,
) {
    if !axis_visible(axis) {
        return;
    }
    let Some(area) = axis.and_then(|axis| axis.split_area.as_ref()) else {
        return;
    };
    if area.show != Some(true) {
        return;
    }
    let colors = split_area_colors(area, theme);
    if colors.is_empty() {
        return;
    }
    let edges = split_area_edges(scale, plot, is_x);
    for (index, pair) in edges.windows(2).enumerate() {
        let (first, second) = (pair[0], pair[1]);
        let (color, opacity) = &colors[index % colors.len()];
        let (x, y, width, height) = if is_x {
            (
                first.min(second),
                plot.top,
                (second - first).abs(),
                plot.height,
            )
        } else {
            (
                plot.left,
                first.min(second),
                plot.width,
                (second - first).abs(),
            )
        };
        scene.push(SceneCommand::Rect {
            x,
            y,
            width,
            height,
            rx: 0.0,
            fill: Some(color.clone()),
            fill_opacity: *opacity,
            stroke: None,
            stroke_width: 0.0,
        });
    }
}

/// Pixel coordinates of the band boundaries (`axisSplitHelper.ts#rectCoordAxisBuildSplitArea`).
fn split_area_edges(scale: &Scale, plot: &Plot, is_x: bool) -> Vec<f64> {
    let coordinate = |normalized: f64| {
        if is_x {
            plot.x(normalized)
        } else {
            plot.y(normalized)
        }
    };
    match scale {
        Scale::Category(category) => {
            let count = category.len();
            if count == 0 {
                return Vec::new();
            }
            if category.boundary_gap {
                (0..=count)
                    .map(|index| coordinate(index as f64 / count as f64))
                    .collect()
            } else {
                (0..count)
                    .map(|index| coordinate(category.normalize(index as f64)))
                    .collect()
            }
        }
        Scale::Linear(_) | Scale::Log(_) => {
            let ticks = scale.ticks().unwrap_or(&[]);
            if ticks.is_empty() {
                return Vec::new();
            }
            let mut edges: Vec<f64> = ticks
                .iter()
                .map(|value| coordinate(scale.normalize(*value)))
                .collect();
            if let Some(first) = edges.first_mut() {
                *first = coordinate(0.0);
            }
            if let Some(last) = edges.last_mut() {
                *last = coordinate(1.0);
            }
            edges
        }
    }
}

/// Default split-area colours (`coord/axisDefault.ts`):
/// `[tokens.color.backgroundTint, tokens.color.backgroundTransparent]`.
fn split_area_colors(area: &echan_model::SplitArea, theme: &Theme) -> Vec<(String, Option<f64>)> {
    let style = area.area_style.as_ref();
    let raw: Vec<String> = match style.and_then(|style| style.color.as_ref()) {
        Some(Value::String(color)) => vec![color.clone()],
        Some(Value::Array(values)) => values
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect(),
        _ => vec![
            theme.background_tint.clone(),
            theme.background_transparent.clone(),
        ],
    };
    let opacity = style.and_then(|style| style.opacity);
    raw.iter()
        .map(|color| {
            let (fill, alpha) = split_color(color);
            (fill, opacity.or(alpha))
        })
        .collect()
}

/// Split a colour into its zrender SVG `fill`/`stroke` spelling and alpha.
///
/// Opaque colours keep their original spelling; `rgba(...)` becomes an opaque
/// `rgb(...)` plus a separate opacity, matching zrender's SVG writer.
pub(crate) fn split_color(color: &str) -> (String, Option<f64>) {
    match parse_color(color) {
        // An opaque colour keeps its original spelling: zrender's SVG writer
        // only rewrites `rgba()` into `rgb()` + `fill-opacity`.
        Some((_, _, _, alpha)) if alpha >= 1.0 => (color.to_string(), None),
        Some((red, green, blue, alpha)) => (
            format!(
                "rgb({},{},{})",
                red.round() as i64,
                green.round() as i64,
                blue.round() as i64
            ),
            Some(alpha),
        ),
        None => (color.to_string(), None),
    }
}

fn draw_split_lines(
    scene: &mut ChartScene,
    scale: &Scale,
    axis: Option<&Axis>,
    is_x: bool,
    plot: &Plot,
    theme: &Theme,
) {
    if !axis_visible(axis) {
        return;
    }
    let default_show = !scale.is_category();
    let split = axis.and_then(|axis| axis.split_line.as_ref());
    let show = split.and_then(|split| split.show).unwrap_or(default_show);
    if !show {
        return;
    }
    let style = split.and_then(|split| split.line_style.as_ref());
    let color = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.split_line.clone());
    let width = style.and_then(|style| style.width).unwrap_or(1.0);
    let dash = line_dash(style.and_then(|style| style.line_type));

    for (_, coordinate) in scale.positions(*plot, is_x) {
        let coordinate = crisp(coordinate, width);
        let d = if is_x {
            format!(
                "M{} {}L{} {}",
                num(coordinate),
                num(plot.top),
                num(coordinate),
                num(plot.bottom())
            )
        } else {
            format!(
                "M{} {}L{} {}",
                num(plot.left),
                num(coordinate),
                num(plot.right()),
                num(coordinate)
            )
        };
        scene.push(SceneCommand::Path {
            d,
            fill: None,
            fill_opacity: None,
            stroke: Some(color.clone()),
            stroke_width: width,
            stroke_dash: dash.clone(),
        });
    }
}

/// One axis label before it is written to the scene.
struct PendingLabel {
    /// Tick value, used to pair a hidden label with its major tick.
    value: f64,
    text: String,
    x: f64,
    y: f64,
    anchor: Anchor,
    ignore: bool,
}

/// `BoundingRect.intersect` with zrender's `touchThreshold: 0.1` px: boxes that
/// merely touch within that margin are not an intersection.
fn labels_overlap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    const TOUCH: f64 = 0.1;
    !(a.2 - TOUCH < b.0 + TOUCH
        || b.2 - TOUCH < a.0 + TOUCH
        || a.3 - TOUCH < b.1 + TOUCH
        || b.3 - TOUCH < a.1 + TOUCH)
}

fn label_box(
    label: &PendingLabel,
    font_size: f64,
    measurer: &dyn TextMeasurer,
) -> (f64, f64, f64, f64) {
    let width = measurer.measure(&label.text, font_size).0;
    let (left, right) = match label.anchor {
        Anchor::Middle => (label.x - width / 2.0, label.x + width / 2.0),
        Anchor::End => (label.x - width, label.x),
        Anchor::Start => (label.x, label.x + width),
    };
    (
        left,
        label.y - font_size / 2.0,
        right,
        label.y + font_size / 2.0,
    )
}

/// `component/axis/AxisBuilder.ts#fixMinMaxLabelShow`: when the outermost label
/// touches its neighbour, `show = Some(false)` hides the outermost one,
/// `Some(true)` hides the neighbour instead, and the default (`None`) hides the
/// outermost.
fn suppress_outer_label(
    labels: &mut [PendingLabel],
    outer: usize,
    inner: usize,
    show: Option<bool>,
    font_size: f64,
    measurer: &dyn TextMeasurer,
) {
    let (Some(outer_label), Some(inner_label)) = (labels.get(outer), labels.get(inner)) else {
        return;
    };
    if outer_label.ignore || inner_label.ignore {
        return;
    }
    if show == Some(false) {
        labels[outer].ignore = true;
        return;
    }
    let outer_box = label_box(outer_label, font_size, measurer);
    let inner_box = label_box(inner_label, font_size, measurer);
    if !labels_overlap(outer_box, inner_box) {
        return;
    }
    if show == Some(true) {
        labels[inner].ignore = true;
    } else {
        labels[outer].ignore = true;
    }
}

/// Side coordinate of an axis' line (`cartesianAxisHelper.ts`).
fn axis_edge(plot: &Plot, position: AxisPosition) -> f64 {
    match position {
        AxisPosition::Top => plot.top,
        AxisPosition::Bottom => plot.bottom(),
        AxisPosition::Left => plot.left,
        AxisPosition::Right => plot.right(),
    }
}

/// Axis-aligned box of a text run, honouring its anchor and rotation. The
/// outer-bounds pass measures labels and names with it
/// (`labelLayoutHelper.ts#computeLabelGeometry`).
#[allow(clippy::too_many_arguments)]
fn text_box(
    text: &str,
    x: f64,
    y: f64,
    anchor: Anchor,
    rotate: f64,
    font_size: f64,
    measurer: &dyn TextMeasurer,
) -> (f64, f64, f64, f64) {
    let width = measurer.measure(text, font_size).0;
    let height = font_size;
    let (left, right) = match anchor {
        Anchor::Middle => (-width / 2.0, width / 2.0),
        Anchor::Start => (0.0, width),
        Anchor::End => (-width, 0.0),
    };
    if rotate == 0.0 {
        return (x + left, y - height / 2.0, x + right, y + height / 2.0);
    }
    let radians = rotate.to_radians();
    let (sin, cos) = radians.sin_cos();
    let mut box_ = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for (corner_x, corner_y) in [
        (left, -height / 2.0),
        (right, -height / 2.0),
        (right, height / 2.0),
        (left, height / 2.0),
    ] {
        let rotated_x = corner_x * cos - corner_y * sin + x;
        let rotated_y = corner_x * sin + corner_y * cos + y;
        box_ = (
            box_.0.min(rotated_x),
            box_.1.min(rotated_y),
            box_.2.max(rotated_x),
            box_.3.max(rotated_y),
        );
    }
    box_
}

/// CSS-array normalization for `textMargin` (`util/format.ts#normalizeCssArray`):
/// `n` → `[n; 4]`, `[a, b]` → `[a, b, a, b]`, `[a, b, c]` → `[a, b, c, b]`.
fn normalize_css_array(value: Option<&Value>, default: [f64; 4]) -> [f64; 4] {
    match value {
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(default[0]);
            [value; 4]
        }
        Some(Value::Array(values)) if !values.is_empty() => {
            let at = |index: usize| {
                values
                    .get(index)
                    .and_then(Value::as_f64)
                    .or_else(|| values.first().and_then(Value::as_f64))
                    .unwrap_or(0.0)
            };
            match values.len() {
                1 => [at(0); 4],
                2 => [at(0), at(1), at(0), at(1)],
                3 => [at(0), at(1), at(2), at(1)],
                _ => [at(0), at(1), at(2), at(3)],
            }
        }
        _ => default,
    }
}

/// `axisDefault.ts` default label margin: `textMargin: [0, 3]`.
const LABEL_TEXT_MARGIN: [f64; 4] = [0.0, 3.0, 0.0, 3.0];

fn label_text_margin(axis: Option<&Axis>) -> [f64; 4] {
    normalize_css_array(
        axis.and_then(|axis| axis.axis_label.as_ref())
            .and_then(|label| label.text_margin.as_ref()),
        LABEL_TEXT_MARGIN,
    )
}

/// Perpendicular and parallel margins of an axis name
/// (`AxisBuilder.ts#DEFAULT_CENTER_NAME_MARGIN_LEVELS` / `..._ENDS_...`).
fn name_margins(location: echan_model::NameLocation, level: usize) -> (f64, f64) {
    const CENTER: [[f64; 4]; 3] = [
        [1.0, 2.0, 1.0, 2.0],
        [5.0, 3.0, 5.0, 3.0],
        [8.0, 3.0, 8.0, 3.0],
    ];
    const ENDS: [[f64; 4]; 3] = [
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 3.0, 0.0, 3.0],
        [0.0, 3.0, 0.0, 3.0],
    ];
    let table = if location == echan_model::NameLocation::Middle {
        CENTER
    } else {
        ENDS
    };
    let margins = table[level.min(2)];
    (margins[0], margins[1])
}

/// `Grid.ts#calcNameMarginLevel`: a name keeps its aggressive margin only when
/// the grid spans more than half of the reference container on the cross axis.
fn name_margin_level(plot: &Plot, viewport: Viewport, is_x: bool) -> usize {
    if is_x {
        if plot.height <= viewport.height / 2.0 {
            0
        } else {
            1
        }
    } else if plot.width <= viewport.width / 2.0 {
        0
    } else {
        2
    }
}

/// An axis name as the painter draws it.
struct AxisNameLayout {
    text: String,
    color: String,
    font_size: f64,
    x: f64,
    y: f64,
    anchor: Anchor,
    rotate: f64,
    /// `(perpendicular, parallel)` margins from `name_margins`.
    margin: (f64, f64),
}

impl AxisNameLayout {
    /// Bounding box of the name grown by its own margins
    /// (`labelLayoutHelper.ts#computeLabelGeometry` with `marginDefault` =
    /// the name margin level, expanded in the text's local frame before the
    /// rotation is applied).
    fn rect(&self, measurer: &dyn TextMeasurer) -> (f64, f64, f64, f64) {
        let box_ = text_box(
            &self.text,
            self.x,
            self.y,
            self.anchor,
            self.rotate,
            self.font_size,
            measurer,
        );
        let rotated = self.rotate.abs() > 45.0;
        let (perpendicular, parallel) = self.margin;
        if rotated {
            (
                box_.0 - perpendicular,
                box_.1 - parallel,
                box_.2 + perpendicular,
                box_.3 + parallel,
            )
        } else {
            (
                box_.0 - parallel,
                box_.1 - perpendicular,
                box_.2 + parallel,
                box_.3 + perpendicular,
            )
        }
    }
}

/// `AxisBuilder#buildAxisName`: `start`/`end` sit on the axis line offset by
/// `nameGap`; a centered name is pulled clear of the label block when it would
/// overlap (`resolveAxisNameOverlap`).
#[allow(clippy::too_many_arguments)]
fn axis_name_layout(
    axis: Option<&Axis>,
    is_x: bool,
    plot: &Plot,
    position: AxisPosition,
    labels: &AxisLabelLayout,
    text_margin: [f64; 4],
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    viewport: Viewport,
    move_overlap: bool,
) -> Option<AxisNameLayout> {
    let axis = axis?;
    let name = axis.name.as_deref()?;
    if name.is_empty() {
        return None;
    }
    let style = axis.name_text_style.as_ref();
    let font_size = style.and_then(|style| style.font_size).unwrap_or(12.0);
    let color = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.text_color_secondary.clone());
    let gap = axis.name_gap.unwrap_or(15.0);
    let location = axis.name_location.unwrap_or(echan_model::NameLocation::End);
    let edge = axis_edge(plot, position);
    let (x, y, anchor, rotate) = if is_x {
        match location {
            echan_model::NameLocation::Start => (plot.left - gap, edge, Anchor::End, 0.0),
            echan_model::NameLocation::Middle => (
                plot.left + plot.width / 2.0,
                edge + position.outward() * (gap + font_size / 2.0),
                Anchor::Middle,
                0.0,
            ),
            echan_model::NameLocation::End => (plot.right() + gap, edge, Anchor::Start, 0.0),
        }
    } else {
        let side = if position == AxisPosition::Right {
            edge + gap
        } else {
            edge - gap
        };
        match location {
            echan_model::NameLocation::Start => (side, plot.bottom(), Anchor::End, -90.0),
            echan_model::NameLocation::Middle => (
                side + position.outward() * font_size / 2.0,
                plot.top + plot.height / 2.0,
                Anchor::Middle,
                -90.0,
            ),
            echan_model::NameLocation::End => (side, plot.top, Anchor::Start, -90.0),
        }
    };
    let mut layout = AxisNameLayout {
        text: name.to_string(),
        color,
        font_size,
        x,
        y,
        anchor,
        rotate,
        margin: name_margins(location, name_margin_level(plot, viewport, is_x)),
    };
    if move_overlap && location == echan_model::NameLocation::Middle {
        move_name_clear_of_labels(
            &mut layout,
            labels,
            text_margin,
            is_x,
            plot,
            position,
            measurer,
        );
    }
    Some(layout)
}

fn union_rect(
    current: Option<(f64, f64, f64, f64)>,
    rect: (f64, f64, f64, f64),
) -> (f64, f64, f64, f64) {
    match current {
        Some((left, top, right, bottom)) => (
            left.min(rect.0),
            top.min(rect.1),
            right.max(rect.2),
            bottom.max(rect.3),
        ),
        None => rect,
    }
}

/// `resolveAxisNameOverlapDefault` + `moveIfOverlap`: a centered name slides
/// outward until its box, grown by its own margins, clears the union of the
/// labels (each grown by the axis `textMargin`) and the 1 px axis-line band
/// (`AxisBuilder.ts#resetOverlapRecordToShared`).
fn move_name_clear_of_labels(
    layout: &mut AxisNameLayout,
    labels: &AxisLabelLayout,
    text_margin: [f64; 4],
    is_x: bool,
    plot: &Plot,
    position: AxisPosition,
    measurer: &dyn TextMeasurer,
) {
    let mut union: Option<(f64, f64, f64, f64)> = None;
    for label in labels.labels.iter().filter(|label| !label.ignore) {
        let box_ = text_box(
            &label.text,
            label.x,
            label.y,
            label.anchor,
            labels.rotate,
            labels.font_size,
            measurer,
        );
        union = Some(union_rect(
            union,
            (
                box_.0 - text_margin[3],
                box_.1 - text_margin[0],
                box_.2 + text_margin[1],
                box_.3 + text_margin[2],
            ),
        ));
    }
    // The axis line itself is a 1 px band in standard-axis coordinates, so a
    // centered name always overlaps in the parallel direction even when the
    // labels are hidden or do not reach the name.
    let edge = axis_edge(plot, position);
    let band = if is_x {
        let (top, bottom) = if position == AxisPosition::Top {
            (edge - 1.0, edge)
        } else {
            (edge, edge + 1.0)
        };
        (plot.left, top, plot.right(), bottom)
    } else {
        let (left, right) = if position == AxisPosition::Right {
            (edge, edge + 1.0)
        } else {
            (edge - 1.0, edge)
        };
        (left, plot.top, right, plot.bottom())
    };
    let union = union_rect(union, band);
    let (left, top, right, bottom) = layout.rect(measurer);
    if !labels_overlap((left, top, right, bottom), union) {
        return;
    }
    let shift = match (is_x, position) {
        (false, AxisPosition::Left) => union.0 - right,
        (false, AxisPosition::Right) => union.2 - left,
        (true, AxisPosition::Bottom) => union.3 - top,
        (true, AxisPosition::Top) => union.1 - bottom,
        _ => 0.0,
    };
    if is_x {
        layout.y += shift;
    } else {
        layout.x += shift;
    }
}

/// `applyProportion`: a label at position `proportion` moves by that fraction
/// of the grid edge shift, so the margin that removes an overflow is divided
/// by the fraction (`Grid.ts#layOutGridByOuterBounds`).
fn scale_overflow(overflow: f64, proportion: f64) -> f64 {
    if overflow > 0.0 && proportion.is_finite() && proportion > 1e-4 {
        overflow / proportion
    } else {
        overflow
    }
}

/// `fillMarginOnOneDimension`: grow the four margins so no label or name
/// crosses the outer bounds. `proportion` scales the axis' own dimension; the
/// perpendicular one is used raw (`NaN` upstream).
fn fill_margin(
    margin: &mut [f64; 4],
    rect: (f64, f64, f64, f64),
    bounds: &Plot,
    is_x: bool,
    proportion: f64,
) {
    if is_x {
        margin[3] = margin[3].max(scale_overflow(bounds.left - rect.0, 1.0 - proportion));
        margin[1] = margin[1].max(scale_overflow(rect.2 - bounds.right(), proportion));
        margin[0] = margin[0].max(bounds.top - rect.1);
        margin[2] = margin[2].max(rect.3 - bounds.bottom());
    } else {
        margin[0] = margin[0].max(scale_overflow(bounds.top - rect.1, proportion));
        margin[2] = margin[2].max(scale_overflow(rect.3 - bounds.bottom(), 1.0 - proportion));
        margin[3] = margin[3].max(bounds.left - rect.0);
        margin[1] = margin[1].max(rect.2 - bounds.right());
    }
}

/// `expandRectOnOneDimension` with `shrinkOrExpand = true`: shift and shrink
/// one dimension, keeping at least `min_size` (the `outerBoundsClamp*`).
fn shrink_one_dimension(
    position: f64,
    size: f64,
    before: f64,
    after: f64,
    min_size: f64,
) -> (f64, f64) {
    let delta_start = -before.max(0.0);
    let delta_end = -after.max(0.0);
    let delta_sum = delta_start + delta_end;
    let mut new_size = size + delta_sum;
    let min_size = min_size.max(0.0).min(size);
    if new_size >= min_size {
        return (position - delta_start, new_size);
    }
    new_size = min_size;
    let new_position = position
        + if delta_start >= 0.0 {
            -delta_start
        } else if delta_end >= 0.0 {
            size + delta_end
        } else if delta_sum.abs() > 1e-8 {
            (size - min_size) * delta_start / delta_sum
        } else {
            0.0
        };
    (new_position, new_size)
}

/// Margin of one axis' labels (and name, when the outer bounds contain it)
/// against the outer bounds.
#[allow(clippy::too_many_arguments)]
fn collect_axis_margins(
    margin: &mut [f64; 4],
    plot: &Plot,
    viewport: Viewport,
    bounds: &Plot,
    scale: &Scale,
    axis: Option<&Axis>,
    is_x: bool,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    categories: &[String],
    include_name: bool,
) {
    let position = axis_position(axis, is_x);
    let layout = axis_label_layout(
        scale, axis, is_x, plot, position, theme, measurer, categories,
    );
    let text_margin = label_text_margin(axis);
    for label in layout.labels.iter().filter(|label| !label.ignore) {
        let box_ = text_box(
            &label.text,
            label.x,
            label.y,
            label.anchor,
            layout.rotate,
            layout.font_size,
            measurer,
        );
        let rect = (
            box_.0 - text_margin[3],
            box_.1 - text_margin[0],
            box_.2 + text_margin[1],
            box_.3 + text_margin[2],
        );
        let normalized = scale.normalize(label.value);
        let proportion = if is_x { normalized } else { 1.0 - normalized };
        fill_margin(margin, rect, bounds, is_x, proportion);
    }
    if !include_name {
        return;
    }
    let Some(name) = axis_name_layout(
        axis,
        is_x,
        plot,
        position,
        &layout,
        text_margin,
        theme,
        measurer,
        viewport,
        true,
    ) else {
        return;
    };
    let centered = axis
        .and_then(|axis| axis.name_location)
        .unwrap_or(echan_model::NameLocation::End)
        == echan_model::NameLocation::Middle;
    let proportion = if centered { 0.5 } else { f64::NAN };
    fill_margin(margin, name.rect(measurer), bounds, is_x, proportion);
}

/// `Grid.ts#layOutGridByOuterBounds` (ECharts 6): after the layout options are
/// resolved, the grid shrinks until every label (and name, when
/// `include_names`) stays inside `bounds`; `min_ratio` is the fraction of each
/// original dimension the shrink may not go below (`outerBoundsClamp*`,
/// `"25%"` by default; the `containLabel` pass disables it).
#[allow(clippy::too_many_arguments)]
fn apply_outer_bounds(
    plot: &mut Plot,
    viewport: Viewport,
    bounds: &Plot,
    grid_index: usize,
    binding: &AxisBinding,
    x_axes: &[Option<&Axis>],
    y_axes: &[Option<&Axis>],
    x_scales: &[Scale],
    y_scales: &[Scale],
    x_categories: &[Vec<String>],
    y_categories: &[Vec<String>],
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    include_names: bool,
    clamp: (f64, f64),
) {
    let mut margin = [0.0f64; 4]; // top, right, bottom, left
    for (axis_index, axis) in x_axes.iter().enumerate() {
        if binding.x_grid[axis_index] != grid_index || !axis_visible(*axis) {
            continue;
        }
        collect_axis_margins(
            &mut margin,
            plot,
            viewport,
            bounds,
            &x_scales[axis_index],
            *axis,
            true,
            theme,
            measurer,
            &x_categories[axis_index],
            include_names,
        );
    }
    for (axis_index, axis) in y_axes.iter().enumerate() {
        if binding.y_grid[axis_index] != grid_index || !axis_visible(*axis) {
            continue;
        }
        collect_axis_margins(
            &mut margin,
            plot,
            viewport,
            bounds,
            &y_scales[axis_index],
            *axis,
            false,
            theme,
            measurer,
            &y_categories[axis_index],
            include_names,
        );
    }
    // The grid rect itself must stay inside the bounds
    // (`fillMarginOnOneDimension(gridRect, .., NaN)`).
    margin[0] = margin[0].max(bounds.top - plot.top);
    margin[1] = margin[1].max(plot.right() - bounds.right());
    margin[2] = margin[2].max(plot.bottom() - bounds.bottom());
    margin[3] = margin[3].max(bounds.left - plot.left);
    if margin.iter().all(|value| *value <= 0.0) {
        return;
    }
    let original = *plot;
    let (left, width) =
        shrink_one_dimension(original.left, original.width, margin[3], margin[1], clamp.0);
    let (top, height) =
        shrink_one_dimension(original.top, original.height, margin[0], margin[2], clamp.1);
    *plot = Plot {
        left,
        top,
        width: width.max(1.0),
        height: height.max(1.0),
    };
}

/// Axis labels as the painter draws them; the outer-bounds pass measures the
/// same rectangles (`AxisBuilder.ts#layOutAxisTickLabel`).
struct AxisLabelLayout {
    font_size: f64,
    rotate: f64,
    labels: Vec<PendingLabel>,
}

#[allow(clippy::too_many_arguments)]
fn axis_label_layout(
    scale: &Scale,
    axis: Option<&Axis>,
    is_x: bool,
    plot: &Plot,
    position: AxisPosition,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    categories: &[String],
) -> AxisLabelLayout {
    let edge = axis_edge(plot, position);
    let positions = scale.positions(*plot, is_x);
    let labels = axis.and_then(|axis| axis.axis_label.as_ref());
    let font_size = label_font_size(axis, theme);
    let margin = labels.and_then(|label| label.margin).unwrap_or(8.0);
    let rotate = labels.and_then(|label| label.rotate).unwrap_or(0.0);
    let inside = labels.and_then(|label| label.inside).unwrap_or(false);
    let mut pending = Vec::new();
    if labels.and_then(|label| label.show).unwrap_or(true) {
        let band_width = match scale {
            Scale::Category(category) => {
                category.band_width(if is_x { plot.width } else { plot.height })
            }
            Scale::Linear(_) | Scale::Log(_) => 0.0,
        };
        let text_width = positions
            .iter()
            .map(|(value, _)| {
                let text = axis_label_text(scale, *value, categories, axis);
                measurer.measure(&text, font_size).0
            })
            .fold(0.0, f64::max);
        let show_every = if labels.and_then(|label| label.hide_overlap).unwrap_or(false)
            && band_width > 0.0
            && text_width > band_width
        {
            (text_width / band_width).ceil().max(1.0) as usize
        } else {
            1
        };

        for (index, (value, coordinate)) in positions.iter().enumerate() {
            let text = axis_label_text(scale, *value, categories, axis);
            if text.is_empty() {
                continue;
            }
            // Labels stay on the grid edge even when the axis line sits on
            // zero (`AxisBuilder` positions labels from the axis extent, not
            // the `onZero` origin).
            let (x, y, anchor) = if inside {
                (*coordinate, edge, Anchor::Middle)
            } else if is_x {
                (
                    *coordinate,
                    edge + position.outward() * (margin + font_size / 2.0),
                    Anchor::Middle,
                )
            } else if position == AxisPosition::Right {
                (edge + margin, *coordinate, Anchor::Start)
            } else {
                (edge - margin, *coordinate, Anchor::End)
            };
            pending.push(PendingLabel {
                value: *value,
                text,
                x,
                y,
                anchor,
                // ECharts' `hideOverlap` marks labels ignored, which also
                // suppresses their major tick (`syncLabelIgnoreToMajorTicks`).
                ignore: index % show_every != 0,
            });
        }

        // `AxisBuilder.ts#fixMinMaxLabelShow`: the outermost value-axis labels
        // are hidden when they collide with their neighbour. Rotated labels use
        // an oriented bounding box upstream; the axis-aligned approximation is
        // only sound at `rotate == 0`, so rotated axes keep every label.
        if rotate == 0.0 {
            let show_min = labels.and_then(|label| label.show_min_label);
            let show_max = labels.and_then(|label| label.show_max_label);
            let last = pending.len().saturating_sub(1);
            if pending.len() >= 2 {
                suppress_outer_label(&mut pending, last, last - 1, show_max, font_size, measurer);
                suppress_outer_label(&mut pending, 0, 1, show_min, font_size, measurer);
            }
        }
    }
    AxisLabelLayout {
        font_size,
        rotate,
        labels: pending,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_axis(
    scene: &mut ChartScene,
    scale: &Scale,
    other_scale: &Scale,
    axis: Option<&Axis>,
    is_x: bool,
    plot: &Plot,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    categories: &[String],
    viewport: Viewport,
    move_overlap: bool,
) {
    if !axis_visible(axis) {
        return;
    }
    let other_is_category = other_scale.is_category();
    let auto_line = scale.is_category() || !other_is_category;
    let show_line = axis
        .and_then(|axis| axis.axis_line.as_ref())
        .and_then(|line| line.show)
        .map(|show| match show {
            echan_model::ShowOrAuto::Bool(value) => value,
            echan_model::ShowOrAuto::Auto => auto_line,
        })
        .unwrap_or(auto_line);

    let position = axis_position(axis, is_x);
    let edge = match position {
        AxisPosition::Top => plot.top,
        AxisPosition::Bottom => plot.bottom(),
        AxisPosition::Left => plot.left,
        AxisPosition::Right => plot.right(),
    };
    let on_zero = axis
        .and_then(|axis| axis.axis_line.as_ref())
        .and_then(|line| line.on_zero)
        .unwrap_or(true);
    // Axis lines sit on the zero of the *other* value axis when it exists
    // (`axisLine.onZero`); otherwise they stay on the grid edge.
    let origin = match other_scale {
        Scale::Linear(other) if on_zero && other.min <= 0.0 && other.max >= 0.0 => {
            if is_x {
                plot.y(other.normalize(0.0))
            } else {
                plot.x(other.normalize(0.0))
            }
        }
        _ => edge,
    };

    let line_style = axis
        .and_then(|axis| axis.axis_line.as_ref())
        .and_then(|line| line.line_style.as_ref());
    let line_color = line_style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.axis_line.clone());
    let line_width = line_style.and_then(|style| style.width).unwrap_or(1.0);

    if show_line {
        let origin = crisp(origin, line_width);
        let d = if is_x {
            format!(
                "M{} {}L{} {}",
                num(plot.left),
                num(origin),
                num(plot.right()),
                num(origin)
            )
        } else {
            format!(
                "M{} {}L{} {}",
                num(origin),
                num(plot.bottom()),
                num(origin),
                num(plot.top)
            )
        };
        scene.push(SceneCommand::Path {
            d,
            fill: None,
            fill_opacity: None,
            stroke: Some(line_color),
            stroke_width: line_width,
            stroke_dash: line_dash(line_style.and_then(|style| style.line_type)),
        });
    }

    let tick = axis.and_then(|axis| axis.axis_tick.as_ref());
    // `cartesianAxisHelper.ts#createCartesianAxisViewCommonPartBuilder`: ticks
    // auto-show when the opposite axis is interval/log, except on a band
    // category axis (`boundaryGap: true`).
    let auto_tick =
        !other_is_category && !matches!(scale, Scale::Category(category) if category.boundary_gap);
    let show_tick = tick
        .and_then(|tick| tick.show)
        .map(|show| match show {
            echan_model::ShowOrAuto::Bool(value) => value,
            echan_model::ShowOrAuto::Auto => auto_tick,
        })
        .unwrap_or(auto_tick);
    let tick_length = tick.and_then(|tick| tick.length).unwrap_or(5.0);
    let tick_inside = tick.and_then(|tick| tick.inside).unwrap_or(false);
    let tick_color = tick
        .and_then(|tick| tick.line_style.as_ref())
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.axis_line.clone());

    let positions = scale.positions(*plot, is_x);
    let layout = axis_label_layout(
        scale, axis, is_x, plot, position, theme, measurer, categories,
    );
    let font_size = layout.font_size;
    let rotate = layout.rotate;
    let pending = &layout.labels;
    let color = label_color(axis, theme);

    // `AxisBuilder.ts#syncLabelIgnoreToMajorTicks`: an ignored label also
    // hides its major tick, unless minor ticks are shown.
    let minor_shown = axis
        .and_then(|axis| axis.minor_tick.as_ref())
        .is_some_and(|minor| minor.show == Some(true));
    if show_tick {
        for (value, coordinate) in &positions {
            if !minor_shown
                && pending
                    .iter()
                    .any(|label| label.ignore && label.value == *value)
            {
                continue;
            }
            let d = tick_path(
                *coordinate,
                origin,
                tick_length,
                tick_inside,
                is_x,
                position.outward(),
            );
            scene.push(SceneCommand::Path {
                d,
                fill: None,
                fill_opacity: None,
                stroke: Some(tick_color.clone()),
                stroke_width: 1.0,
                stroke_dash: None,
            });
        }
    }
    if let Some(minor) = axis.and_then(|axis| axis.minor_tick.as_ref())
        && minor.show == Some(true)
        && let Scale::Linear(linear) = scale
    {
        let split_number = minor.split_number.unwrap_or(5.0).clamp(1.0, 100.0);
        let length = minor.length.unwrap_or(3.0);
        let minor_color = minor
            .line_style
            .as_ref()
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.axis_line.clone());
        for pair in linear.ticks.windows(2) {
            let step = (pair[1] - pair[0]) / split_number;
            for index in 1..split_number as usize {
                let value = pair[0] + step * index as f64;
                let coordinate = if is_x {
                    plot.x(linear.normalize(value))
                } else {
                    plot.y(linear.normalize(value))
                };
                scene.push(SceneCommand::Path {
                    d: tick_path(
                        coordinate,
                        origin,
                        length,
                        tick_inside,
                        is_x,
                        position.outward(),
                    ),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(minor_color.clone()),
                    stroke_width: 1.0,
                    stroke_dash: None,
                });
            }
        }
    }

    for label in pending {
        if label.ignore {
            continue;
        }
        scene.push(SceneCommand::text(
            label.x,
            label.y,
            label.text.clone(),
            color.clone(),
            font_size,
            label.anchor,
            TextBaseline::Central,
            rotate,
        ));
    }

    if let Some(name) = axis_name_layout(
        axis,
        is_x,
        plot,
        position,
        &layout,
        label_text_margin(axis),
        theme,
        measurer,
        viewport,
        move_overlap,
    ) {
        scene.push(SceneCommand::text(
            name.x,
            name.y,
            name.text,
            name.color,
            name.font_size,
            name.anchor,
            TextBaseline::Central,
            name.rotate,
        ));
    }
}

pub(crate) fn series_color(
    series: &Series,
    theme: &Theme,
    index: usize,
    palette: Option<&[String]>,
) -> String {
    series
        .item_style
        .as_ref()
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| {
            palette
                .filter(|palette| !palette.is_empty())
                .map(|palette| palette[index % palette.len()].clone())
                .unwrap_or_else(|| theme.series_color(index).to_string())
        })
}

fn series_points(
    series: &Series,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
) -> Vec<Option<(usize, f64, f64)>> {
    series_points_stacked(series, x_scale, y_scale, plot, None)
}

/// One series' stacked value and the value it is stacked on.
///
/// ECharts writes the cumulative value into `stackResultDimension` and the
/// previous cumulative value into `stackedOverDimension`
/// (`src/processor/dataStack.ts#calculateStack`). The default `stackStrategy`
/// is `samesign`, so a positive value only stacks on a positive cumulative
/// value and a negative one only on a negative cumulative value.
#[derive(Debug, Clone, Default)]
struct StackedSeries {
    cumulative: Vec<Option<f64>>,
    baseline: Vec<Option<f64>>,
}

/// Resolve every series' stack values in document order.
///
/// A series stacks on the nearest preceding series in the same `stack` group
/// that has a value at the same data index; when no such value exists the
/// baseline is the value origin (0 for Cartesian axes), exactly like
/// `getStackedOnPoint` (`src/chart/line/helper.ts`).
fn build_stacks(option: &EChartsOption, binding: &AxisBinding) -> Vec<Option<StackedSeries>> {
    let mut stacks: Vec<Option<StackedSeries>> = vec![None; option.series.len()];
    for (index, series) in option.series.iter().enumerate() {
        let Some(group) = series.stack.as_deref().filter(|group| !group.is_empty()) else {
            continue;
        };
        let values: Vec<Option<f64>> = series
            .data
            .iter()
            .map(|item| item.as_ref().and_then(DataItem::value))
            .collect();
        let mut cumulative = values.clone();
        let mut baseline = vec![None; values.len()];
        for (data_index, value) in values.iter().enumerate() {
            let Some(sum) = *value else { continue };
            for previous in (0..index).rev() {
                if option.series[previous].stack.as_deref() != Some(group) {
                    continue;
                }
                if binding.series_y.get(previous).copied().unwrap_or(0)
                    != binding.series_y.get(index).copied().unwrap_or(0)
                {
                    continue;
                }
                let Some(previous_stack) = stacks[previous].as_ref() else {
                    continue;
                };
                let Some(over) = previous_stack.cumulative.get(data_index).copied().flatten()
                else {
                    continue;
                };
                if (sum >= 0.0 && over > 0.0) || (sum <= 0.0 && over < 0.0) {
                    cumulative[data_index] = Some(sum + over);
                    baseline[data_index] = Some(over);
                    break;
                }
            }
        }
        stacks[index] = Some(StackedSeries {
            cumulative,
            baseline,
        });
    }
    stacks
}

fn series_points_stacked(
    series: &Series,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
    stacked: Option<&StackedSeries>,
) -> Vec<Option<(usize, f64, f64)>> {
    series
        .data
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let item = item.as_ref()?;
            let x_value = if x_scale.is_category() {
                item.pair(0).unwrap_or(index as f64)
            } else if y_scale.is_category() {
                item.value()?
            } else {
                item.pair(0).unwrap_or(index as f64)
            };
            let y_value = if y_scale.is_category() {
                item.pair(1).unwrap_or(index as f64)
            } else if let Some(stacked) = stacked {
                stacked.cumulative.get(index).copied().flatten()?
            } else {
                item.value()?
            };
            let x = plot.x(x_scale.normalize(x_value));
            let y = plot.y(y_scale.normalize(y_value));
            Some((index, x, y))
        })
        .collect()
}

/// The pixel y of the baseline under one stacked point. A missing baseline
/// means the value origin, which is 0 for a Cartesian value axis.
fn stack_baseline_y(
    index: usize,
    stacked: Option<&StackedSeries>,
    y_scale: &Scale,
    plot: &Plot,
) -> f64 {
    stacked
        .and_then(|stacked| stacked.baseline.get(index).copied().flatten())
        .map(|value| plot.y(y_scale.normalize(value)))
        .unwrap_or_else(|| map_zero(y_scale, *plot))
}

fn split_segments(
    points: &[Option<(usize, f64, f64)>],
    connect_nulls: bool,
) -> Vec<Vec<(usize, f64, f64)>> {
    let mut segments: Vec<Vec<(usize, f64, f64)>> = Vec::new();
    let mut current: Vec<(usize, f64, f64)> = Vec::new();
    for point in points {
        match point {
            Some(point) => current.push(*point),
            None => {
                if connect_nulls {
                    continue;
                }
                if !current.is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
            }
        }
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}

fn smooth_ratio(series: &Series) -> f64 {
    match series.smooth {
        Some(Smooth::Bool(true)) => 0.5,
        Some(Smooth::Bool(false)) | None => 0.0,
        Some(Smooth::Ratio(value)) => value,
    }
}

fn path_from_points(points: &[(usize, f64, f64)], smooth: f64) -> String {
    if points.is_empty() {
        return String::new();
    }
    if smooth > 0.0 && points.len() >= 2 {
        return smooth_path(points, smooth);
    }
    let mut d = format!("M{} {}", num(points[0].1), num(points[0].2));
    for point in &points[1..] {
        d.push_str(&format!("L{} {}", num(point.1), num(point.2)));
    }
    d
}

/// Faithful port of ECharts' `drawSegment` smoothing
/// (`src/chart/line/poly.ts`), not zrender's Catmull-Rom helper: the line chart
/// uses `ECPolyline`, whose control points include the next-segment constraint.
fn smooth_path(points: &[(usize, f64, f64)], smooth: f64) -> String {
    let len = points.len();
    let mut d = format!("M{} {}", num(points[0].1), num(points[0].2));
    let mut prev_x = points[0].1;
    let mut prev_y = points[0].2;
    let mut control_x = points[0].1;
    let mut control_y = points[0].2;
    let mut index = 1;

    while index < len {
        let (_, mut x, mut y) = points[index];
        let dx = x - prev_x;
        let dy = y - prev_y;
        // `poly.ts#drawSegment`: a tiny segment is ignored without moving
        // `prevX`/`prevY`; the displacement accumulates until the next drawn
        // point.
        if dx * dx + dy * dy < 0.5 {
            index += 1;
            continue;
        }
        // Skip duplicate consecutive points (they advance both `idx` and the
        // loop counter upstream).
        let mut next_index = index + 1;
        while next_index < len && points[next_index].1 == x && points[next_index].2 == y {
            index += 1;
            next_index += 1;
            if index >= len {
                break;
            }
            x = points[index].1;
            y = points[index].2;
        }
        let (next_control_x, next_control_y);
        let (control1_x, control1_y);
        if next_index >= len {
            control1_x = x;
            control1_y = y;
            next_control_x = x;
            next_control_y = y;
        } else {
            let (_, next_x, next_y) = points[next_index];
            let mut vx = next_x - prev_x;
            let mut vy = next_y - prev_y;
            let dx0 = x - prev_x;
            let dx1 = next_x - x;
            let dy0 = y - prev_y;
            let dy1 = next_y - y;
            let len_prev = (dx0 * dx0 + dy0 * dy0).sqrt();
            let len_next = (dx1 * dx1 + dy1 * dy1).sqrt();
            let ratio_next = if len_next + len_prev == 0.0 {
                0.5
            } else {
                len_next / (len_next + len_prev)
            };
            let mut cpx1 = x - vx * smooth * (1.0 - ratio_next);
            let mut cpy1 = y - vy * smooth * (1.0 - ratio_next);
            let mut next_cpx0 = x + vx * smooth * ratio_next;
            let mut next_cpy0 = y + vy * smooth * ratio_next;

            // Constrain the next control point inside the segment box.
            next_cpx0 = next_cpx0.min(next_x.max(x));
            next_cpy0 = next_cpy0.min(next_y.max(y));
            next_cpx0 = next_cpx0.max(next_x.min(x));
            next_cpy0 = next_cpy0.max(next_y.min(y));

            vx = next_cpx0 - x;
            vy = next_cpy0 - y;
            if len_next != 0.0 {
                cpx1 = x - vx * len_prev / len_next;
                cpy1 = y - vy * len_prev / len_next;
            }
            cpx1 = cpx1.min(prev_x.max(x));
            cpy1 = cpy1.min(prev_y.max(y));
            cpx1 = cpx1.max(prev_x.min(x));
            cpy1 = cpy1.max(prev_y.min(y));

            let vx = x - cpx1;
            let vy = y - cpy1;
            if len_prev != 0.0 {
                next_cpx0 = x + vx * len_next / len_prev;
                next_cpy0 = y + vy * len_next / len_prev;
            }
            control1_x = cpx1;
            control1_y = cpy1;
            next_control_x = next_cpx0;
            next_control_y = next_cpy0;
        }

        d.push_str(&format!(
            "C{} {} {} {} {} {}",
            num(control_x),
            num(control_y),
            num(control1_x),
            num(control1_y),
            num(x),
            num(y)
        ));
        control_x = next_control_x;
        control_y = next_control_y;
        prev_x = x;
        prev_y = y;
        index += 1;
    }
    d
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    scene: &mut ChartScene,
    series: &Series,
    color: &str,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    stacked: Option<&StackedSeries>,
) {
    let points = series_points_stacked(series, x_scale, y_scale, plot, stacked);
    let segments = split_segments(&points, series.connect_nulls.unwrap_or(false));
    let smooth = smooth_ratio(series);
    let line_style = series.line_style.as_ref();
    let stroke = line_style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| color.to_string());
    let width = line_style.and_then(|style| style.width).unwrap_or(2.0);
    let dash = line_dash(line_style.and_then(|style| style.line_type));

    for segment in &segments {
        if segment.len() < 2 {
            continue;
        }
        let top = path_from_points(segment, smooth);
        if let Some(area) = series.area_style.as_ref() {
            // Area between this line and the stacked baseline, following
            // `LineView._newPolygon`: the top points, then the stacked-on
            // points in reverse order.
            let mut d = top.clone();
            for (index, x, _) in segment.iter().rev() {
                let baseline = stack_baseline_y(*index, stacked, y_scale, plot);
                d.push_str(&format!("L{} {}", num(*x), num(baseline)));
            }
            d.push('Z');
            scene.push(SceneCommand::Path {
                d,
                fill: Some(
                    area.color_string()
                        .map(str::to_string)
                        .unwrap_or_else(|| color.to_string()),
                ),
                fill_opacity: Some(area.opacity.unwrap_or(0.7)),
                stroke: None,
                stroke_width: 0.0,
                stroke_dash: None,
            });
        }
        scene.push(SceneCommand::Path {
            d: top,
            fill: None,
            fill_opacity: None,
            stroke: Some(stroke.clone()),
            stroke_width: width,
            stroke_dash: dash.clone(),
        });
    }

    let show_symbol = series.show_symbol.unwrap_or(true)
        && series.symbol.as_deref() != Some("none")
        && series
            .symbol_size
            .map(|size| size.width() > 0.0)
            .unwrap_or(true);
    // `LineSeries.defaultOption.symbolSize` (`src/chart/line/LineSeries.ts`).
    let symbol_size = series
        .symbol_size
        .unwrap_or(SymbolSize::Uniform(6.0))
        .width();
    // `LineSeries.defaultOption.symbol` is `emptyCircle`; an `empty*` symbol is
    // painted white with a series-coloured 2px border
    // (`symbolPathSetColor` in `src/util/symbol.ts`).
    let empty = series
        .symbol
        .as_deref()
        .map(|symbol| symbol.starts_with("empty"))
        .unwrap_or(true);
    if show_symbol {
        for segment in &segments {
            for (_, x, y) in segment {
                scene.push(SceneCommand::Circle {
                    cx: *x,
                    cy: *y,
                    r: symbol_size / 2.0,
                    fill: Some(if empty {
                        "#fff".to_string()
                    } else {
                        stroke.clone()
                    }),
                    fill_opacity: None,
                    stroke: empty.then(|| stroke.clone()),
                    stroke_width: if empty { 2.0 } else { 0.0 },
                });
            }
        }
    }

    draw_series_labels(
        scene,
        series,
        &points,
        x_scale,
        y_scale,
        theme,
        measurer,
        symbol_size,
        "top",
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_bar(
    scene: &mut ChartScene,
    series: &Series,
    color: &str,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    slot: Option<&BarSlot>,
    stacked: Option<&StackedSeries>,
    horizontal: bool,
    item_colors: Option<&[Option<String>]>,
) {
    let Some(slot) = slot else { return };
    let style = series.item_style.as_ref();
    let opacity = style.and_then(|style| style.opacity);
    let stroke = style.and_then(|style| style.border_color.clone());
    let stroke_width = style.and_then(|style| style.border_width).unwrap_or(0.0);
    let points = bar_points(series, x_scale, y_scale, plot, stacked, horizontal);
    for point in points.iter().flatten() {
        let (index, x, y) = *point;
        let fill = item_colors
            .and_then(|colors| colors.get(index))
            .cloned()
            .flatten()
            .unwrap_or_else(|| color.to_string());
        let radius = style
            .and_then(|style| style.border_radius.as_ref())
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        if horizontal {
            // Horizontal bars grow along x from the value origin and are
            // centred on the category band along y.
            let baseline = map_zero_x(x_scale, *plot);
            let left = x.min(baseline);
            let width = (x - baseline).abs();
            let top = slot_top(slot, index, y_scale, plot);
            scene.push(SceneCommand::Rect {
                x: left,
                y: top,
                width,
                height: slot.width,
                rx: radius.min(slot.width / 2.0).max(0.0),
                fill: Some(fill.clone()),
                fill_opacity: opacity,
                stroke: stroke.clone().filter(|_| stroke_width > 0.0),
                stroke_width,
            });
            continue;
        }
        // Category bars are centred on the band; value-axis bars are centred
        // on the data point itself (`barGrid.ts#makeColumnLayout`).
        let left = if x_scale.is_category() {
            slot_left(slot, point.0, x_scale, plot)
        } else {
            x + slot.offset
        };
        // A stacked bar grows from the previous cumulative value; an unstacked
        // bar grows from the value origin.
        let baseline = stack_baseline_y(index, stacked, y_scale, plot);
        let top = y.min(baseline);
        let height = (y - baseline).abs();
        scene.push(SceneCommand::Rect {
            x: left,
            y: top,
            width: slot.width,
            height,
            rx: radius.min(slot.width / 2.0).max(0.0),
            fill: Some(fill.clone()),
            fill_opacity: opacity,
            stroke: stroke.clone().filter(|_| stroke_width > 0.0),
            stroke_width,
        });
    }
    let default_position = if horizontal { "right" } else { "top" };
    draw_series_labels(
        scene,
        series,
        &points,
        x_scale,
        y_scale,
        theme,
        measurer,
        0.0,
        default_position,
        color,
    );
}

/// Points for one bar series. Horizontal bars carry `[value, categoryIndex]`
/// (dataset `encode` resolves them that way); vertical bars follow the line
/// point rules, including stacking.
fn bar_points(
    series: &Series,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
    stacked: Option<&StackedSeries>,
    horizontal: bool,
) -> Vec<Option<(usize, f64, f64)>> {
    if !horizontal {
        return series_points_stacked(series, x_scale, y_scale, plot, stacked);
    }
    series
        .data
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let item = item.as_ref()?;
            let x_value = item.pair(0)?;
            let y_value = item.pair(1).unwrap_or(index as f64);
            Some((
                index,
                plot.x(x_scale.normalize(x_value)),
                plot.y(y_scale.normalize(y_value)),
            ))
        })
        .collect()
}

/// Draw one `candlestick` series.
///
/// Semantics from `chart/candlestick/candlestickLayout.ts` (body/wick ends,
/// `calculateCandleWidth`, `getSign`) and
/// `chart/candlestick/candlestickVisual.ts` (`color`/`color0`,
/// `borderColor`/`borderColor0`, `borderColorDoji`). Data items are
/// `[open, close, lowest, highest]`; the category axis supplies the x position.
fn draw_candlestick(
    scene: &mut ChartScene,
    series: &Series,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
) {
    let style = series.item_style.as_ref();
    let border_width = style.and_then(|style| style.border_width).unwrap_or(1.0);
    let opacity = style.and_then(|style| style.opacity);
    let positive_color = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| "#eb5454".to_string());
    let negative_color = style
        .and_then(|style| style.color0.clone())
        .unwrap_or_else(|| "#47b262".to_string());
    let positive_border = style
        .and_then(|style| style.border_color.clone())
        .unwrap_or_else(|| positive_color.clone());
    let negative_border = style
        .and_then(|style| style.border_color0.clone())
        .unwrap_or_else(|| negative_color.clone());
    let doji_border = style.and_then(|style| style.border_color_doji.clone());

    // `calculateCandleWidth`: a category base axis uses its band width; a
    // value axis divides the extent by the data count.
    let band = match x_scale {
        Scale::Category(category) => category.band_width(plot.width),
        _ => plot.width / series.data.len().max(1) as f64,
    };
    let bar_max_width = series
        .bar_max_width
        .map(|width| width.resolve(band))
        .unwrap_or(band);
    let bar_min_width = series
        .bar_min_width
        .map(|width| width.resolve(band))
        .unwrap_or(1.0);
    let candle_width = series
        .bar_width
        .map(|width| width.resolve(band))
        .unwrap_or_else(|| (band / 2.0).min(bar_max_width).max(bar_min_width));
    // `isSimpleBox: candleWidth <= 1.3` collapses the body to the wick.
    let simple_box = candle_width <= 1.3;

    let mut previous_close: Option<f64> = None;
    for (index, item) in series.data.iter().enumerate() {
        let Some(item) = item else {
            // A null item still occupies a store slot, so a following doji
            // compares against `NaN` (`candlestickLayout.ts#getSign`).
            previous_close = Some(f64::NAN);
            continue;
        };
        let (Some(open), Some(close), Some(lowest), Some(highest)) =
            (item.pair(0), item.pair(1), item.pair(2), item.pair(3))
        else {
            previous_close = Some(f64::NAN);
            continue;
        };
        // `getSign`: a doji with `borderColorDoji` is sign 0; otherwise it
        // inherits the previous close's direction.
        let sign = if open > close {
            -1
        } else if open < close {
            1
        } else if doji_border.is_some() {
            0
        } else if previous_close.is_none_or(|previous| previous <= close) {
            1
        } else {
            -1
        };
        previous_close = Some(close);

        let center_x = plot.x(x_scale.normalize(index as f64));
        let high = open.max(close);
        let low = open.min(close);
        let y_high = plot.y(y_scale.normalize(high));
        let y_low = plot.y(y_scale.normalize(low));
        let y_highest = plot.y(y_scale.normalize(highest));
        let y_lowest = plot.y(y_scale.normalize(lowest));
        // `subPixelOptimizePoint` only touches the category (x) coordinate; the
        // body edges use `subPixelOptimize(x, 1, false/true)`.
        let wick_x = sub_pixel_optimize(center_x, 1.0, false);
        let left = sub_pixel_optimize(center_x - candle_width / 2.0, 1.0, true);
        let right = sub_pixel_optimize(center_x + candle_width / 2.0, 1.0, false);

        let mut path = String::new();
        if simple_box {
            path.push_str(&format!(
                "M{} {}L{} {}",
                num(wick_x),
                num(y_highest),
                num(wick_x),
                num(y_lowest)
            ));
        } else {
            path.push_str(&format!(
                "M{} {}L{} {}L{} {}L{} {}Z",
                num(left),
                num(y_high),
                num(right),
                num(y_high),
                num(right),
                num(y_low),
                num(left),
                num(y_low)
            ));
            path.push_str(&format!(
                "M{} {}L{} {}M{} {}L{} {}",
                num(wick_x),
                num(y_highest),
                num(wick_x),
                num(y_high),
                num(wick_x),
                num(y_lowest),
                num(wick_x),
                num(y_low)
            ));
        }

        // `candlestickVisual`: positive candles use `color`/`borderColor`,
        // negative ones `color0`/`borderColor0`; a doji with
        // `borderColorDoji` strokes with it.
        let fill = if sign > 0 {
            positive_color.clone()
        } else {
            negative_color.clone()
        };
        let stroke = if sign == 0 {
            doji_border.clone()
        } else if sign > 0 {
            Some(positive_border.clone())
        } else {
            Some(negative_border.clone())
        }
        .filter(|_| border_width > 0.0);
        scene.push(SceneCommand::Path {
            d: path,
            fill: Some(fill),
            fill_opacity: opacity,
            stroke,
            stroke_width: border_width,
            stroke_dash: None,
        });
    }
}

/// zrender `graphic/helper/subPixelOptimize.ts#subPixelOptimize`: align a
/// coordinate so a 1px stroke lands on a device pixel.
fn sub_pixel_optimize(position: f64, line_width: f64, positive: bool) -> f64 {
    if line_width == 0.0 {
        return position;
    }
    let doubled = (position * 2.0).round();
    if ((doubled + line_width.round()) as i64) % 2 == 0 {
        doubled / 2.0
    } else if positive {
        (doubled + 1.0) / 2.0
    } else {
        (doubled - 1.0) / 2.0
    }
}

/// Scatter marker geometry resolved from a series `symbol`.
enum ScatterSymbol {
    /// Built-in or `path://` marker normalized to the unit box.
    Path(String),
    /// Default circle (or an unrecognized non-path symbol).
    Circle,
    /// A `path://` marker whose path data is malformed or unsupported.
    /// ECharts builds an empty/invalid path here; never fall back to a circle.
    InvalidPath,
}

/// The SVG path data behind a `path://` symbol, with ECharts' `empty` prefix
/// handling (`src/util/symbol.ts#createSymbol`).
fn symbol_path_data(symbol: &str) -> Option<&str> {
    let symbol = symbol.strip_prefix("empty").unwrap_or(symbol);
    symbol.strip_prefix("path://")
}

/// Resolves a scatter symbol to its unit-box path (`symbol.ts#createSymbol`).
///
/// zrender creates path symbols with `createSymbol(symbol, -1, -1, 2, 2, ...)`;
/// scatter leaves `symbolKeepAspect` unset, so `makePath` uses `cover` layout
/// and stretches the path bounding box to `(-1, -1, 2, 2)` before the symbol's
/// `symbolSize / 2` scale is applied.
fn resolve_scatter_symbol(symbol: &str) -> ScatterSymbol {
    if let Some(path_data) = symbol_path_data(symbol) {
        return match crate::gauge::transform_icon_path(path_data, -1.0, -1.0, 2.0, 2.0, false) {
            Some(d) => ScatterSymbol::Path(d),
            None => ScatterSymbol::InvalidPath,
        };
    }
    match symbol {
        "rect" => ScatterSymbol::Path("M-1 -1l2 0l0 2l-2 0Z".to_string()),
        "triangle" => ScatterSymbol::Path("M0 -1L1 1L-1 1Z".to_string()),
        "diamond" => ScatterSymbol::Path("M0 -1L1 0L0 1L-1 0Z".to_string()),
        _ => ScatterSymbol::Circle,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_scatter(
    scene: &mut ChartScene,
    series: &Series,
    color: &str,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    item_colors: Option<&[Option<String>]>,
) {
    let points = series_points(series, x_scale, y_scale, plot);
    // `ScatterSeries.defaultOption.symbolSize` and `itemStyle.opacity`
    // (`src/chart/scatter/ScatterSeries.ts`). Symbol shapes other than the
    // default circle are unit paths scaled by `symbolSize / 2`, matching
    // zrender's `symbolShapeMakers`/`createSymbol` and its SVG transform.
    // `path://` markers use the same `makePath` `cover` resize as zrender
    // (`src/util/symbol.ts#createSymbol`, `src/util/graphic.ts#makePath`).
    let symbol_size = series.symbol_size.unwrap_or(SymbolSize::Uniform(10.0));
    let size = symbol_size.width();
    let size_height = symbol_size.height();
    let symbol = series.symbol.as_deref().unwrap_or("circle");
    let shape = resolve_scatter_symbol(symbol);
    let style = series.item_style.as_ref();
    let opacity = style.and_then(|style| style.opacity).unwrap_or(0.8);
    let empty = series
        .symbol
        .as_deref()
        .map(|symbol| symbol.starts_with("empty"))
        .unwrap_or(false);
    // Scatter items may be hollow: `itemStyle.color: "transparent"` with a
    // `borderColor`/`borderWidth` stroke (the deck's Smith-chart markers).
    let fill = style
        .and_then(|style| style.color.clone())
        .filter(|color| color != "transparent");
    let border = style.and_then(|style| style.border_color.clone());
    let border_width = style.and_then(|style| style.border_width).unwrap_or(0.0);
    if size > 0.0 {
        for point in points.iter().flatten() {
            let (index, x, y) = *point;
            if let Some(item_fill) = item_colors
                .and_then(|colors| colors.get(index))
                .and_then(|color| color.clone())
            {
                match &shape {
                    ScatterSymbol::Path(d) => push_scaled_symbol(
                        scene,
                        d,
                        (x, y),
                        (size, size_height),
                        Some(item_fill),
                        Some(opacity),
                        None,
                        0.0,
                    ),
                    ScatterSymbol::Circle => scene.push(SceneCommand::Circle {
                        cx: x,
                        cy: y,
                        r: size / 2.0,
                        fill: Some(item_fill),
                        fill_opacity: Some(opacity),
                        stroke: None,
                        stroke_width: 0.0,
                    }),
                    ScatterSymbol::InvalidPath => {}
                }
                continue;
            }
            let (circle_fill, circle_fill_opacity, circle_stroke, circle_width) =
                match (&fill, &border) {
                    (Some(fill), Some(border)) => (
                        Some(fill.clone()),
                        Some(opacity),
                        Some(border.clone()),
                        border_width,
                    ),
                    (Some(fill), None) => (
                        Some(if empty {
                            "#fff".to_string()
                        } else {
                            fill.clone()
                        }),
                        Some(opacity),
                        empty.then(|| fill.clone()),
                        if empty { 2.0 } else { 0.0 },
                    ),
                    (None, Some(border)) => (None, None, Some(border.clone()), border_width),
                    (None, None) => (
                        Some(if empty {
                            "#fff".to_string()
                        } else {
                            color.to_string()
                        }),
                        Some(opacity),
                        empty.then(|| color.to_string()),
                        if empty { 2.0 } else { 0.0 },
                    ),
                };
            match &shape {
                ScatterSymbol::Path(d) => push_scaled_symbol(
                    scene,
                    d,
                    (x, y),
                    (size, size_height),
                    circle_fill,
                    circle_fill_opacity,
                    circle_stroke,
                    circle_width,
                ),
                ScatterSymbol::Circle => scene.push(SceneCommand::Circle {
                    cx: x,
                    cy: y,
                    r: size / 2.0,
                    fill: circle_fill,
                    fill_opacity: circle_fill_opacity,
                    stroke: circle_stroke,
                    stroke_width: circle_width,
                }),
                ScatterSymbol::InvalidPath => {}
            }
        }
    }
    draw_series_labels(
        scene, series, &points, x_scale, y_scale, theme, measurer, size, "inside", color,
    );
}

/// Pushes a zrender symbol unit path under the `symbolSize / 2` scale matrix.
///
/// The SVG writer draws the unit path with `matrix(sx,0,0,sy,x,y)`; a world
/// space stroke width is divided by the scale because the matrix scales the
/// stroke too (ECharts' Smith rect/triangle markers: stroke 2 at scale 3.5).
#[allow(clippy::too_many_arguments)]
fn push_scaled_symbol(
    scene: &mut ChartScene,
    d: &str,
    point: (f64, f64),
    size: (f64, f64),
    fill: Option<String>,
    fill_opacity: Option<f64>,
    stroke: Option<String>,
    stroke_width: f64,
) {
    let sx = size.0 / 2.0;
    let sy = size.1 / 2.0;
    if sx <= 0.0 || sy <= 0.0 {
        return;
    }
    // zrender `Transformable#getLineScale` returns `sqrt(|det|)` for the
    // affine matrix; with `[sx, 0, 0, sy]` that is `sqrt(sx * sy)`.
    let local_stroke = if stroke.is_some() {
        stroke_width / (sx * sy).abs().sqrt()
    } else {
        0.0
    };
    scene.push(SceneCommand::PathStyled {
        d: d.to_string(),
        fill,
        fill_opacity,
        stroke,
        stroke_width: local_stroke,
        stroke_dash: None,
        transform: Some([sx, 0.0, 0.0, sy, point.0, point.1]),
        shadow: None,
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_series_labels(
    scene: &mut ChartScene,
    series: &Series,
    points: &[Option<(usize, f64, f64)>],
    x_scale: &Scale,
    y_scale: &Scale,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
    symbol_size: f64,
    default_position: &str,
    color: &str,
) {
    let Some(label) = series.label.as_ref() else {
        return;
    };
    if label.show != Some(true) {
        return;
    }
    let font_size = label.font_size.unwrap_or(theme.font_size as f64);
    let position = label.position.as_deref().unwrap_or(default_position);
    // zrender `Path#getInsideTextFill` / `#getInsideTextStroke`: labels drawn on
    // a symbol pick a contrast colour from the symbol fill; light text gets the
    // symbol colour as a halo. Line/bar labels fall back to the dark label
    // colour instead (`zrender/src/config.ts`).
    let scatter = series.kind() == "scatter";
    let text_fill = match label.color.clone() {
        Some(color) => color,
        None if scatter => inside_label_fill(color).to_string(),
        None => "#333".to_string(),
    };
    let contrast = if label.color.is_none() && scatter && parse_lum(&text_fill) >= 0.4 {
        Some((color.to_string(), 0.8))
    } else {
        None
    };
    let fill = text_fill;
    let series_name = series.name.as_deref().unwrap_or("");
    for point in points.iter().flatten() {
        let (index, x, y) = *point;
        let name = series
            .data
            .get(index)
            .and_then(|item| item.as_ref())
            .and_then(|item| item.name())
            .map(str::to_string)
            .unwrap_or_else(|| index.to_string());
        let value = series
            .data
            .get(index)
            .and_then(|item| item.as_ref())
            .and_then(|item| item.value())
            .map(|value| format_value(value, x_scale, y_scale))
            .unwrap_or_default();
        let text = apply_formatter(label.formatter.as_deref(), &value, &name, series_name);
        let text = if text.is_empty() {
            if name.is_empty() { value } else { name }
        } else {
            text
        };
        if text.is_empty() {
            continue;
        }
        let (offset_x, offset_y, anchor, baseline) =
            label_offset(position, symbol_size, label.distance.unwrap_or(5.0));
        let (text_x, text_y) = match (position, anchor) {
            ("left", Anchor::End) => (x - offset_x, y),
            ("right", Anchor::Start) => (x + offset_x, y),
            ("top", _) => (x, y - offset_y),
            ("bottom", _) => (x, y + offset_y),
            _ => (x + offset_x, y + offset_y),
        };
        let width = measurer.measure(&text, font_size).0;
        let _ = width;
        scene.push(SceneCommand::Text {
            x: text_x,
            y: text_y,
            text,
            fill: fill.clone(),
            fill_opacity: contrast.as_ref().map(|(_, opacity)| *opacity),
            stroke: contrast.as_ref().map(|(stroke, _)| stroke.clone()),
            stroke_width: if contrast.is_some() { 2.0 } else { 0.0 },
            stroke_opacity: contrast.as_ref().map(|(_, opacity)| *opacity),
            font_size,
            font_weight: None,
            anchor,
            baseline,
            rotate: 0.0,
        });
    }
}

fn label_offset(
    position: &str,
    symbol_size: f64,
    distance: f64,
) -> (f64, f64, Anchor, TextBaseline) {
    let half = symbol_size / 2.0;
    match position {
        "left" => (half + distance, 0.0, Anchor::End, TextBaseline::Central),
        "right" => (half + distance, 0.0, Anchor::Start, TextBaseline::Central),
        "bottom" => (
            0.0,
            half + distance + 6.0,
            Anchor::Middle,
            TextBaseline::Central,
        ),
        "inside" => (0.0, 0.0, Anchor::Middle, TextBaseline::Central),
        _ => (
            0.0,
            half + distance + 6.0,
            Anchor::Middle,
            TextBaseline::Central,
        ),
    }
}

fn format_value(value: f64, _x_scale: &Scale, _y_scale: &Scale) -> String {
    // A series label defaults to the raw value text (`labelHelper.ts#
    // getDefaultLabel`), not the comma-grouped axis-label format.
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

fn map_zero(y_scale: &Scale, plot: Plot) -> f64 {
    match y_scale {
        Scale::Linear(linear) => {
            if linear.min <= 0.0 && linear.max >= 0.0 {
                plot.y(linear.normalize(0.0))
            } else if linear.min > 0.0 {
                plot.bottom()
            } else {
                plot.top
            }
        }
        Scale::Category(_) => plot.bottom(),
        Scale::Log(_) => plot.bottom(),
    }
}

/// Pixel x of the value origin for horizontal bars.
fn map_zero_x(x_scale: &Scale, plot: Plot) -> f64 {
    match x_scale {
        Scale::Linear(linear) => {
            if linear.min <= 0.0 && linear.max >= 0.0 {
                plot.x(linear.normalize(0.0))
            } else if linear.min > 0.0 {
                plot.left
            } else {
                plot.right()
            }
        }
        Scale::Category(_) => plot.left,
        Scale::Log(_) => plot.left,
    }
}

#[derive(Debug, Clone, Copy)]
struct BarSlot {
    /// Horizontal offset from the category centre.
    offset: f64,
    width: f64,
}

fn slot_left(slot: &BarSlot, index: usize, x_scale: &Scale, plot: &Plot) -> f64 {
    let center = match x_scale {
        Scale::Category(category) => plot.x(category.normalize(index as f64)),
        Scale::Linear(linear) => plot.x(linear.normalize(index as f64)),
        Scale::Log(scale) => plot.x(scale.normalize(index as f64)),
    };
    center + slot.offset
}

/// Top of a horizontal bar slot: the category centre plus the slot offset.
fn slot_top(slot: &BarSlot, index: usize, y_scale: &Scale, plot: &Plot) -> f64 {
    let center = match y_scale {
        Scale::Category(category) => plot.y(category.normalize(index as f64)),
        Scale::Linear(linear) => plot.y(linear.normalize(index as f64)),
        Scale::Log(scale) => plot.y(scale.normalize(index as f64)),
    };
    center + slot.offset
}

#[allow(clippy::too_many_arguments)]
fn plan_bars(
    series: &[Series],
    bar_indices: &[usize],
    categories: &[String],
    y_categories: &[String],
    x_scale: &Scale,
    _y_scale: &Scale,
    plot: &Plot,
    horizontal: bool,
) -> std::collections::BTreeMap<usize, BarSlot> {
    let mut slots = std::collections::BTreeMap::new();
    // Stacked bars share one column (`barGrid.ts#doCalBarWidthAndOffset`
    // groups series by `stack` before assigning widths and offsets).
    let mut units: Vec<Vec<usize>> = Vec::new();
    for &series_index in bar_indices {
        let stack = series[series_index]
            .stack
            .as_deref()
            .filter(|stack| !stack.is_empty());
        if let Some(stack) = stack
            && let Some(unit) = units
                .iter_mut()
                .find(|unit| series[unit[0]].stack.as_deref() == Some(stack))
        {
            unit.push(series_index);
            continue;
        }
        units.push(vec![series_index]);
    }
    let count = units.len();
    if count == 0 {
        return slots;
    }
    // `barGrid.ts#makeColumnLayout`: a category axis uses its band width; a
    // value axis uses the smallest positive gap between the bar x values,
    // mapped to pixels with the axis span (a single value uses the whole axis).
    let band = if horizontal {
        if y_categories.is_empty() {
            plot.height
        } else {
            plot.height / y_categories.len() as f64
        }
    } else if categories.is_empty() {
        value_axis_band(series, bar_indices, x_scale, plot)
    } else {
        plot.width / categories.len() as f64
    };
    if !band.is_finite() || band <= 0.0 {
        return slots;
    }
    // `barGrid.ts#makeColumnLayout`: the last series that sets
    // `barCategoryGap` wins; otherwise the default shrinks as groups grow.
    let category_gap = bar_indices
        .iter()
        .rev()
        .find_map(|index| series[*index].bar_category_gap)
        .map(|gap| gap.resolve(band))
        .unwrap_or_else(|| (35.0 - count as f64 * 4.0).max(15.0) / 100.0 * band);
    let bar_gap = bar_gap_ratio(series, bar_indices);
    let mut remained = band;
    let mut auto_count = count;
    let mut widths = vec![0.0; count];

    for (position, unit) in units.iter().enumerate() {
        if let Some(width) = series[unit[0]].bar_width.map(|width| width.resolve(band)) {
            widths[position] = width.min(remained);
            remained -= widths[position];
            auto_count -= 1;
        }
    }
    let auto = if auto_count > 0 {
        ((remained - category_gap) / (auto_count as f64 + (auto_count as f64 - 1.0) * bar_gap))
            .max(0.0)
    } else {
        0.0
    };
    for width in &mut widths {
        if *width == 0.0 {
            *width = auto;
        }
    }

    let total = widths.iter().sum::<f64>()
        + widths
            .iter()
            .take(count.saturating_sub(1))
            .map(|width| width * bar_gap)
            .sum::<f64>();
    let mut left = -total / 2.0;
    for (position, unit) in units.iter().enumerate() {
        for series_index in unit {
            slots.insert(
                *series_index,
                BarSlot {
                    offset: left,
                    width: widths[position],
                },
            );
        }
        left += widths[position] * (1.0 + bar_gap);
    }
    slots
}

/// Smallest positive gap between the bar series' x values, in pixels
/// (`barGrid.ts#makeColumnLayout`, `getValueAxesMinGaps`).
fn value_axis_band(series: &[Series], bar_indices: &[usize], x_scale: &Scale, plot: &Plot) -> f64 {
    let Scale::Linear(linear) = x_scale else {
        return plot.width;
    };
    let span = linear.max - linear.min;
    if span <= 0.0 {
        return plot.width;
    }
    let mut values: Vec<f64> = bar_indices
        .iter()
        .flat_map(|index| series[*index].data.iter().flatten())
        .filter_map(|item| item.pair(0))
        .collect();
    values.sort_by(f64::total_cmp);
    values.dedup();
    let gap = values
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|gap| *gap > 0.0)
        .fold(f64::INFINITY, f64::min);
    if gap.is_finite() {
        plot.width / span * gap
    } else {
        plot.width
    }
}

/// ECharts `barGap` (default `'10%'`): a fraction of the bar width.
fn bar_gap_ratio(series: &[Series], bar_indices: &[usize]) -> f64 {
    let value = bar_indices
        .last()
        .and_then(|index| series.get(*index))
        .and_then(|series| series.bar_gap.as_ref());
    match value {
        Some(serde_json::Value::Number(number)) => number.as_f64().unwrap_or(0.1),
        Some(serde_json::Value::String(text)) => text
            .trim()
            .strip_suffix('%')
            .and_then(|percent| percent.parse::<f64>().ok())
            .map(|percent| percent / 100.0)
            .unwrap_or(0.1),
        _ => 0.1,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mark_lines(
    scene: &mut ChartScene,
    series: &Series,
    color: &str,
    x_scale: &Scale,
    y_scale: &Scale,
    plot: &Plot,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    let Some(mark_line) = series.mark_line.as_ref() else {
        return;
    };
    let style = mark_line.line_style.as_ref();
    let stroke = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| color.to_string());
    let width = style.and_then(|style| style.width).unwrap_or(1.0);
    let dash = line_dash(style.and_then(|style| style.line_type)).or(Some(vec![4.0, 2.0]));
    for entry in &mark_line.data {
        if let MarkLineEntry::Between(pair) = entry {
            let points: Vec<(f64, f64)> = pair
                .iter()
                .filter_map(|item| {
                    let coord = item.coord.as_ref()?;
                    let x = coord.first().copied()?;
                    let y = coord.get(1).copied()?;
                    match (x_scale, y_scale) {
                        (Scale::Linear(xs), Scale::Linear(ys)) => {
                            Some((plot.x(xs.normalize(x)), plot.y(ys.normalize(y))))
                        }
                        _ => None,
                    }
                })
                .collect();
            if let [start, end] = points.as_slice() {
                scene.push(SceneCommand::Path {
                    d: format!(
                        "M{} {}L{} {}",
                        num(start.0),
                        num(start.1),
                        num(end.0),
                        num(end.1)
                    ),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(stroke.clone()),
                    stroke_width: width,
                    stroke_dash: dash.clone(),
                });
                let label = mark_line.label.as_ref();
                if label.and_then(|label| label.show).unwrap_or(true) {
                    let text = apply_formatter(
                        label.and_then(|label| label.formatter.as_deref()),
                        "",
                        "",
                        "",
                    );
                    let font_size = label
                        .and_then(|label| label.font_size)
                        .unwrap_or(theme.font_size as f64);
                    // `MarkLineView` places an `end` label just past the last
                    // point, right-aligned.
                    scene.push(SceneCommand::text(
                        end.0 + 5.0,
                        end.1 - font_size / 2.0,
                        text,
                        label
                            .and_then(|label| label.color.clone())
                            .unwrap_or_else(|| theme.text_color.clone()),
                        font_size,
                        Anchor::End,
                        TextBaseline::Central,
                        0.0,
                    ));
                }
            }
            continue;
        }
        let MarkLineEntry::Object(item) = entry else {
            continue;
        };
        if let Some(value) = item.y_axis
            && let Scale::Linear(linear) = y_scale
        {
            let y = plot.y(linear.normalize(value));
            scene.push(SceneCommand::Path {
                d: format!(
                    "M{} {}L{} {}",
                    num(plot.left),
                    num(y),
                    num(plot.right()),
                    num(y)
                ),
                fill: None,
                fill_opacity: None,
                stroke: Some(stroke.clone()),
                stroke_width: width,
                stroke_dash: dash.clone(),
            });
            let label = item.label.as_ref().or(mark_line.label.as_ref());
            if label.and_then(|label| label.show).unwrap_or(true) {
                let text = apply_formatter(
                    label.and_then(|label| label.formatter.as_deref()),
                    &linear.label(value),
                    &linear.label(value),
                    "",
                );
                let font_size = label
                    .and_then(|label| label.font_size)
                    .unwrap_or(theme.font_size as f64);
                // MarkLine `label.position`: the deck uses `insideEndTop`
                // (`MarkLineView`): anchored inside the right end, with the
                // text baseline sitting `distance` above the line.
                let (x, y, anchor) = match label.and_then(|label| label.position.as_deref()) {
                    Some("insideEndTop") => {
                        let distance = label.and_then(|label| label.distance).unwrap_or(5.0);
                        (
                            plot.right() - distance,
                            y - distance - font_size / 2.0,
                            Anchor::End,
                        )
                    }
                    _ => (plot.right() + 5.0, y, Anchor::Start),
                };
                scene.push(SceneCommand::text(
                    x,
                    y,
                    text,
                    label
                        .and_then(|label| label.color.clone())
                        .unwrap_or_else(|| theme.text_color.clone()),
                    font_size,
                    anchor,
                    TextBaseline::Central,
                    0.0,
                ));
            }
            let _ = measurer;
        } else if let Some(value) = item.x_axis
            && let Scale::Linear(linear) = x_scale
        {
            let x = plot.x(linear.normalize(value));
            scene.push(SceneCommand::Path {
                d: format!(
                    "M{} {}L{} {}",
                    num(x),
                    num(plot.top),
                    num(x),
                    num(plot.bottom())
                ),
                fill: None,
                fill_opacity: None,
                stroke: Some(stroke.clone()),
                stroke_width: width,
                stroke_dash: dash.clone(),
            });
        }
    }
}

fn draw_title(
    scene: &mut ChartScene,
    title: &Title,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    if title.show == Some(false) {
        return;
    }
    let text = title.text.as_deref().unwrap_or("");
    if text.is_empty() && title.subtext.is_none() {
        return;
    }
    let left = title.left.unwrap_or(Position::Center);
    let top = title
        .top
        .unwrap_or(Position::Px(15.0))
        .resolve(viewport.height);
    // ECharts wraps the title in a box with `padding: 5`
    // (`component/title/install.ts`); the text is placed inside that box.
    let group_y = top + 5.0;
    let anchor = match left {
        Position::Start | Position::Px(_) | Position::Percent(_) => Anchor::Start,
        Position::Center => Anchor::Middle,
        Position::End => Anchor::End,
    };
    let x = left.resolve(viewport.width);
    let style = title.text_style.as_ref();
    let font_size = style.and_then(|style| style.font_size).unwrap_or(18.0);
    let color = style
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.text_color.clone());
    // `TitleModel.defaultOption` (`component/title/install.ts`): the title text
    // is bold unless `textStyle.fontWeight` overrides it.
    let font_weight = style
        .and_then(|style| style.font_weight.clone())
        .unwrap_or_else(|| "bold".to_string());
    if !text.is_empty() {
        let _ = measurer;
        scene.push(
            SceneCommand::text(
                x,
                group_y + font_size / 2.0,
                text.to_string(),
                color,
                font_size,
                anchor,
                TextBaseline::Central,
                0.0,
            )
            .with_font_weight(font_weight),
        );
    }
    if let Some(subtext) = title.subtext.as_deref()
        && !subtext.is_empty()
    {
        let sub_style = title.subtext_style.as_ref();
        let sub_size = sub_style.and_then(|style| style.font_size).unwrap_or(12.0);
        // `TitleModel.defaultOption` (`component/title/install.ts`):
        // `subtextStyle.color` is `tokens.color.quaternary`.
        let sub_color = sub_style
            .and_then(|style| style.color.clone())
            .unwrap_or_else(|| theme.text_color_quaternary.clone());
        scene.push(SceneCommand::text(
            x,
            group_y + font_size + 10.0 + sub_size / 2.0,
            subtext.to_string(),
            sub_color,
            sub_size,
            anchor,
            TextBaseline::Central,
            0.0,
        ));
    }
}

/// Half the border width that expands a scatter legend symbol's box.
///
/// ECharts' box layout grows a symbol's bounding box by half its stroke
/// (`zrender/src/graphic/Displayable.ts#getBoundingRect`). Pie icons handle
/// that expansion separately through `itemStyle.borderWidth`.
fn scatter_legend_border_half(series: Option<&Series>) -> f64 {
    series
        .filter(|series| series.kind() == "scatter")
        .and_then(|series| series.item_style.as_ref())
        .filter(|style| style.border_color.is_some())
        .map(|style| style.border_width.unwrap_or(1.0) / 2.0)
        .unwrap_or(0.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_legend(
    scene: &mut ChartScene,
    legend: &Legend,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    if legend.show == Some(false) {
        return;
    }

    // One legend entry. Pie legends list data-item names (`colorBy: 'data'`),
    // every other series lists its own name.
    struct Entry<'a> {
        name: String,
        series: Option<&'a Series>,
        color: String,
        icon: LegendIcon,
        /// Raw SVG path data for a `path://` legend icon.
        path: Option<String>,
    }

    let mut entries: Vec<Entry> = Vec::new();
    if !legend.data.is_empty() {
        for value in &legend.data {
            let name = value_label(value);
            let (series, series_index, data_index) = find_legend_target(&option.series, &name);
            // `LegendView.renderInner` only paints an entry when a series or a
            // data item carries the name; an unmatched name is a dev warning.
            let Some(series) = series else {
                continue;
            };
            let explicit_icon = entry_icon(value);
            let icon = legend_icon(explicit_icon.as_deref(), Some(series));
            let path = legend_path(icon, explicit_icon.as_deref(), Some(series));
            let color = entry_color(value).unwrap_or_else(|| {
                legend_entry_color(
                    option,
                    theme,
                    Some(series),
                    series_index,
                    data_index,
                    entries.len(),
                )
            });
            entries.push(Entry {
                name,
                series: Some(series),
                color,
                icon,
                path,
            });
        }
    } else {
        for (series_index, series) in option.series.iter().enumerate() {
            let icon = legend_icon(None, Some(series));
            let path = legend_path(icon, None, Some(series));
            if series.kind() == "pie" || series.kind() == "radar" {
                for (data_index, item) in series.data.iter().enumerate() {
                    let Some(item) = item else {
                        continue;
                    };
                    let Some(name) = item.name() else {
                        continue;
                    };
                    let color = if series.kind() == "radar" {
                        crate::radar::radar_data_color(
                            option,
                            theme,
                            radar_data_index(option, series_index, data_index),
                        )
                    } else {
                        data_color(option, theme, series, data_index)
                    };
                    entries.push(Entry {
                        name: name.to_string(),
                        series: Some(series),
                        color,
                        icon,
                        path: path.clone(),
                    });
                }
            } else if let Some(name) = series.name.as_deref()
                && !name.is_empty()
            {
                entries.push(Entry {
                    name: name.to_string(),
                    series: Some(series),
                    color: series_color(series, theme, series_index, option.color.as_deref()),
                    icon,
                    path,
                });
            }
        }
    }
    if entries.is_empty() {
        return;
    }

    let item_width = legend.item_width.unwrap_or(25.0);
    let item_height = legend.item_height.unwrap_or(14.0);
    let item_gap = legend.item_gap.unwrap_or(8.0);
    let font_size = legend
        .text_style
        .as_ref()
        .and_then(|style| style.font_size)
        .unwrap_or(theme.font_size as f64);
    let text_color = legend
        .text_style
        .as_ref()
        .and_then(|style| style.color.clone())
        .unwrap_or_else(|| theme.text_color_secondary.clone());

    // A pie icon inherits `itemStyle.borderWidth`; the border expands the item's
    // bounding box by half its width (`boxLayout`), so the icon sits that far
    // inside the content origin.
    let icon_inset = |series: Option<&Series>| match series {
        Some(series) if series.kind() == "pie" => series
            .item_style
            .as_ref()
            .filter(|style| style.border_color.is_some())
            .map(|style| style.border_width.unwrap_or(1.0) / 2.0)
            .unwrap_or(0.0),
        _ => 0.0,
    };

    // Legend layout mirrors `boxLayout` (`src/util/layout.ts`): each item is
    // advanced by its bounding box, so the icon's left edge matters. A line
    // icon starts at `-lineWidth/2` (the stroke straddles x=0), a fill-only bar
    // icon at 0, and a scatter circle at `(itemWidth - itemHeight)/2`. The text
    // ends the box at `itemWidth + 5 + textWidth`.
    let icon_left = |entry: &Entry<'_>| match entry.icon {
        LegendIcon::Circle => {
            (item_width - item_height) / 2.0 - scatter_legend_border_half(entry.series)
        }
        LegendIcon::Rect if entry.series.map(Series::kind) == Some("scatter") => {
            -scatter_legend_border_half(entry.series)
        }
        LegendIcon::Rect | LegendIcon::RoundRect => 0.0,
        LegendIcon::Triangle | LegendIcon::Diamond | LegendIcon::Path => {
            -scatter_legend_border_half(entry.series)
        }
        LegendIcon::Line => {
            -entry
                .series
                .and_then(|series| series.line_style.as_ref())
                .and_then(|style| style.width)
                .unwrap_or(2.0)
                / 2.0
        }
    };

    let lefts: Vec<f64> = entries.iter().map(icon_left).collect();
    let rights: Vec<f64> = entries
        .iter()
        .map(|entry| item_width + 5.0 + measurer.measure(&entry.name, font_size).0)
        .collect();
    let widths: Vec<f64> = (0..entries.len())
        .map(|index| rights[index] - lefts[index])
        .collect();

    let padding = legend_padding(legend.padding.as_ref());
    let vertical = legend.orient.as_deref() == Some("vertical");
    let mut offsets = vec![0.0; entries.len()];
    let mut rows = vec![0usize; entries.len()];
    let mut row_origins = vec![0.0; entries.len()];
    let mut content_width;
    let content_height;

    // `boxLayout` advances a row by the union of its item bounding boxes plus
    // the item gap. A line icon's box includes the legend symbol at 80% of the
    // item height (an `empty*` symbol's 2px stroke expands it), and a bordered
    // pie icon expands by half its border on each side. The text box is
    // `font_size` tall and centred on `item_height / 2`.
    let item_bbox = |entry: &Entry<'_>| -> (f64, f64) {
        let series = entry.series;
        let (icon_top, icon_bottom) = match entry.icon {
            LegendIcon::Circle if series.map(Series::kind) == Some("pie") => {
                let inset = icon_inset(series);
                (-inset, item_height + inset)
            }
            LegendIcon::Circle | LegendIcon::Rect | LegendIcon::RoundRect => {
                let half = scatter_legend_border_half(series);
                (-half, item_height + half)
            }
            LegendIcon::Triangle | LegendIcon::Diamond | LegendIcon::Path => {
                let half = scatter_legend_border_half(series);
                (-half, item_height + half)
            }
            LegendIcon::Line => {
                let symbol = series
                    .and_then(|series| series.symbol.as_deref())
                    .unwrap_or("emptyCircle");
                let size = item_height * 0.8;
                let (top, height) = if symbol.starts_with("empty") {
                    (item_height / 2.0 - size / 2.0 - 1.0, size + 2.0)
                } else {
                    (item_height / 2.0 - size / 2.0, size)
                };
                (top, top + height)
            }
        };
        let text_top = item_height / 2.0 - font_size / 2.0;
        let text_bottom = item_height / 2.0 + font_size / 2.0;
        let top = icon_top.min(text_top);
        let bottom = icon_bottom.max(text_bottom);
        (top, bottom - top)
    };
    let bboxes: Vec<(f64, f64)> = entries.iter().map(item_bbox).collect();

    if vertical {
        let mut top = 0.0;
        for (index, (bbox_top, height)) in bboxes.iter().enumerate() {
            rows[index] = index;
            row_origins[index] = top - bbox_top;
            top += height + item_gap;
        }
        content_width = widths.iter().copied().fold(0.0, f64::max);
        content_height = (top - item_gap).max(0.0);
    } else {
        // `layoutUtil.box` (`src/util/layout.ts`): a horizontal legend wraps to
        // a new row when the next item's right edge would exceed the available
        // width. The available width is the viewport shrunk by the padding.
        let mut max_x = f64::NEG_INFINITY;
        let mut row = 0usize;
        let mut x = 0.0;
        let max_width = viewport.width - padding[1] - padding[3];
        for index in 0..entries.len() {
            let next_left = lefts.get(index + 1).copied().unwrap_or(lefts[index]);
            let advance = widths[index] + (lefts[index] - next_left);
            if index > 0 && x + advance > max_width {
                row += 1;
                x = 0.0;
            }
            offsets[index] = x;
            rows[index] = row;
            max_x = max_x.max(x + rights[index]);
            x += advance + item_gap;
        }
        let min_x = lefts.first().copied().unwrap_or(0.0);
        content_width = max_x - min_x;
        let row_count = rows.last().copied().unwrap_or(0) as usize + 1;
        let mut row_min = vec![f64::INFINITY; row_count];
        let mut row_max = vec![f64::NEG_INFINITY; row_count];
        for (index, (bbox_top, height)) in bboxes.iter().enumerate() {
            let slot = rows[index];
            row_min[slot] = row_min[slot].min(*bbox_top);
            row_max[slot] = row_max[slot].max(bbox_top + height);
        }
        let mut top = 0.0;
        let mut row_origin = vec![0.0; row_count];
        for slot in 0..row_count {
            row_origin[slot] = top - row_min[slot];
            top += (row_max[slot] - row_min[slot]) + item_gap;
        }
        for (index, slot) in rows.iter().enumerate() {
            row_origins[index] = row_origin[*slot];
        }
        content_height = (top - item_gap).max(0.0);
    }
    if !content_width.is_finite() || content_width <= 0.0 {
        content_width = widths.iter().copied().fold(0.0, f64::max);
    }

    // `layoutUtil.getLayoutRect` with the legend padding as margin.
    let min_x = lefts.first().copied().unwrap_or(0.0);
    let left = legend.left.unwrap_or(Position::Center);
    let origin_x = match left {
        Position::Start => padding[3],
        Position::Center => (viewport.width - content_width) / 2.0,
        Position::End => viewport.width - content_width - padding[1],
        Position::Px(value) => value + padding[3],
        Position::Percent(percent) => viewport.width * percent / 100.0 + padding[3],
    };
    // `LegendModel.defaultOption` pins `bottom: tokens.size.m` (= 15); an
    // explicit `top` wins.
    let origin_y = if let Some(top) = legend.top {
        match top {
            Position::Start => padding[0],
            Position::Center => (viewport.height - content_height) / 2.0,
            Position::End => viewport.height - content_height - padding[2],
            Position::Px(value) => value + padding[0],
            Position::Percent(percent) => viewport.height * percent / 100.0 + padding[0],
        }
    } else {
        let bottom = legend
            .bottom
            .map_or(15.0, |bottom| bottom.resolve(viewport.height));
        viewport.height - bottom - content_height - padding[2]
    };

    // `makeBackground` paints a box behind the entries: the content origin
    // grown by the padding (`listComponent.ts#makeBackground`).
    let border_width = legend.border_width.unwrap_or(0.0);
    if legend.background_color.is_some() || border_width > 0.0 {
        let width = content_width + padding[1] + padding[3];
        let height = content_height + padding[0] + padding[2];
        let radius = legend
            .border_radius
            .as_ref()
            .and_then(|value| match value {
                Value::Number(number) => number.as_f64(),
                Value::Array(values) => values.first().and_then(Value::as_f64),
                _ => None,
            })
            .unwrap_or(0.0);
        let d = if radius > 0.0 {
            rounded_rect_path(
                origin_x - padding[3],
                origin_y - padding[0],
                width,
                height,
                radius,
            )
        } else {
            plain_rect_path(origin_x - padding[3], origin_y - padding[0], width, height)
        };
        let (fill, fill_opacity) = legend
            .background_color
            .as_deref()
            .map(split_color)
            .unwrap_or((String::new(), None));
        scene.push(SceneCommand::Path {
            d,
            fill: legend.background_color.as_ref().map(|_| fill),
            fill_opacity,
            stroke: legend.border_color.clone(),
            stroke_width: border_width,
            stroke_dash: None,
        });
    }

    for (index, entry) in entries.iter().enumerate() {
        let x = origin_x - min_x + offsets[index];
        let row_y = origin_y + row_origins[index];
        let center_y = row_y + item_height / 2.0;
        let color = entry.color.clone();
        let series = entry.series;

        // ECharts legend icons follow the entry's `icon` or the series type: a
        // line stroke for line series, a rounded rect for bar and pie series,
        // a symbol for scatter.
        match entry.icon {
            LegendIcon::RoundRect | LegendIcon::Rect => {
                let style = series.and_then(|series| series.item_style.as_ref());
                let border_color = style.and_then(|style| style.border_color.clone());
                let border_width = style.and_then(|style| style.border_width).unwrap_or(1.0);
                // A plain `rect` icon is the symboType's rectangle; `roundRect`
                // keeps the rounded bar/pie icon.
                let d = if entry.icon == LegendIcon::Rect {
                    plain_rect_path(x, row_y, item_width, item_height)
                } else {
                    rounded_rect_path(x, row_y, item_width, item_height, 3.5)
                };
                let stroked = style
                    .and_then(|style| style.border_color.as_ref())
                    .is_some();
                let stroke_width = if entry.icon == LegendIcon::Rect {
                    // `handleCommonProps`: an `auto` borderWidth becomes 2 when
                    // the series itself carries a border.
                    if stroked { 2.0 } else { 0.0 }
                } else if series.map(Series::kind) == Some("pie") && stroked {
                    border_width
                } else {
                    0.0
                };
                let scatter = series.map(Series::kind) == Some("scatter");
                let transparent = color == "transparent";
                let fill_opacity = if transparent {
                    None
                } else if scatter {
                    Some(style.and_then(|style| style.opacity).unwrap_or(0.8))
                } else {
                    style.and_then(|style| style.opacity)
                };
                scene.push(SceneCommand::Path {
                    d,
                    fill: (!transparent).then_some(color.clone()),
                    fill_opacity,
                    stroke: border_color,
                    stroke_width,
                    stroke_dash: None,
                });
            }
            LegendIcon::Circle => {
                // `ScatterSeries.itemStyle.opacity` defaults to 0.8, and the
                // legend icon inherits the series style. A transparent fill with
                // a `borderColor` (the deck's hollow markers) becomes a stroked
                // ring rather than a solid dot.
                let style = series.and_then(|series| series.item_style.as_ref());
                let fill = style
                    .and_then(|style| style.color.clone())
                    .filter(|color| color != "transparent");
                let border = style.and_then(|style| style.border_color.clone());
                let opacity = style.and_then(|style| style.opacity).unwrap_or(0.8);
                let radius = item_width.min(item_height) / 2.0;
                match (fill, border) {
                    (Some(fill), Some(border)) => scene.push(SceneCommand::Circle {
                        cx: x + item_width / 2.0,
                        cy: center_y,
                        r: radius,
                        fill: Some(fill),
                        fill_opacity: Some(opacity),
                        stroke: Some(border),
                        stroke_width: style.and_then(|style| style.border_width).unwrap_or(0.0),
                    }),
                    (None, Some(border)) => scene.push(SceneCommand::Circle {
                        cx: x + item_width / 2.0,
                        cy: center_y,
                        r: radius,
                        fill: None,
                        fill_opacity: None,
                        stroke: Some(border),
                        stroke_width: style.and_then(|style| style.border_width).unwrap_or(1.0),
                    }),
                    (fill, _) => scene.push(SceneCommand::Circle {
                        cx: x + item_width / 2.0,
                        cy: center_y,
                        // `symbolShapeMakers.circle`: radius = min(width, height) / 2.
                        r: radius,
                        fill: Some(fill.unwrap_or_else(|| color.clone())),
                        fill_opacity: Some(opacity),
                        stroke: None,
                        stroke_width: 0.0,
                    }),
                }
            }
            LegendIcon::Triangle | LegendIcon::Diamond => {
                let style = series.and_then(|series| series.item_style.as_ref());
                let border_color = style.and_then(|style| style.border_color.clone());
                let border_width = style.and_then(|style| style.border_width).unwrap_or(1.0);
                let d = if entry.icon == LegendIcon::Triangle {
                    format!(
                        "M{} {}L{} {}L{} {}Z",
                        num(x + item_width / 2.0),
                        num(row_y),
                        num(x + item_width),
                        num(row_y + item_height),
                        num(x),
                        num(row_y + item_height)
                    )
                } else {
                    format!(
                        "M{} {}L{} {}L{} {}L{} {}Z",
                        num(x + item_width / 2.0),
                        num(row_y),
                        num(x + item_width),
                        num(row_y + item_height / 2.0),
                        num(x + item_width / 2.0),
                        num(row_y + item_height),
                        num(x),
                        num(row_y + item_height / 2.0)
                    )
                };
                let scatter = series.map(Series::kind) == Some("scatter");
                let transparent = color == "transparent";
                let fill_opacity = if transparent {
                    None
                } else if scatter {
                    Some(style.and_then(|style| style.opacity).unwrap_or(0.8))
                } else {
                    style.and_then(|style| style.opacity)
                };
                let stroke_width = if border_color.is_some() {
                    border_width
                } else {
                    0.0
                };
                scene.push(SceneCommand::Path {
                    d,
                    fill: (!transparent).then_some(color.clone()),
                    fill_opacity,
                    stroke: border_color,
                    stroke_width,
                    stroke_dash: None,
                });
            }
            LegendIcon::Path => {
                // `LegendModel.defaultOption.symbolKeepAspect` is true, so
                // `createSymbol`/`makePath` centers the path at its intrinsic
                // aspect ratio inside the legend item box (`LegendModel.ts`,
                // `src/util/symbol.ts#createSymbol`, `src/util/graphic.ts#makePath`).
                let style = series.and_then(|series| series.item_style.as_ref());
                let border_color = style.and_then(|style| style.border_color.clone());
                let border_width = style.and_then(|style| style.border_width).unwrap_or(1.0);
                let d = entry.path.as_deref().and_then(|path| {
                    crate::gauge::transform_icon_path(path, x, row_y, item_width, item_height, true)
                });
                if let Some(d) = d {
                    let scatter = series.map(Series::kind) == Some("scatter");
                    let transparent = color == "transparent";
                    let fill_opacity = if transparent {
                        None
                    } else if scatter {
                        Some(style.and_then(|style| style.opacity).unwrap_or(0.8))
                    } else {
                        style.and_then(|style| style.opacity)
                    };
                    let stroke_width = if border_color.is_some() {
                        border_width
                    } else {
                        0.0
                    };
                    scene.push(SceneCommand::Path {
                        d,
                        fill: (!transparent).then_some(color.clone()),
                        fill_opacity,
                        stroke: border_color,
                        stroke_width,
                        stroke_dash: None,
                    });
                }
            }
            LegendIcon::Line => {
                let width = series
                    .and_then(|series| series.line_style.as_ref())
                    .and_then(|style| style.width)
                    .unwrap_or(2.0);
                scene.push(SceneCommand::Path {
                    d: format!(
                        "M{} {}L{} {}",
                        num(x),
                        num(center_y),
                        num(x + item_width),
                        num(center_y)
                    ),
                    fill: None,
                    fill_opacity: None,
                    stroke: Some(color.clone()),
                    stroke_width: width,
                    stroke_dash: None,
                });
                // `LineSeries#getLegendIcon`: the line icon also carries the
                // series symbol at 80% of the legend item height. Without it the
                // legend only shows a bare stroke.
                draw_legend_line_symbol(
                    scene,
                    series,
                    &color,
                    x + item_width / 2.0,
                    center_y,
                    item_height,
                );
            }
        }
        scene.push(SceneCommand::text(
            x + item_width + 5.0,
            center_y,
            entry.name.clone(),
            text_color.clone(),
            font_size,
            Anchor::Start,
            TextBaseline::Central,
            0.0,
        ));
    }
}

/// Palette index of one radar data item: radar series share one `colorBy:
/// 'data'` scope in series order (`visual/style.ts#dataColorPaletteTask`).
fn radar_data_index(option: &EChartsOption, series_index: usize, data_index: usize) -> usize {
    let before: usize = option
        .series
        .iter()
        .take(series_index)
        .filter(|series| series.kind() == "radar")
        .map(|series| series.data.len())
        .sum();
    before + data_index
}

/// Resolve a legend name to its series, series index, and (for pie/radar) data
/// index.
fn find_legend_target<'a>(
    series_list: &'a [Series],
    name: &str,
) -> (Option<&'a Series>, Option<usize>, Option<usize>) {
    for (series_index, series) in series_list.iter().enumerate() {
        if series.kind() == "pie" || series.kind() == "radar" {
            if let Some(data_index) = series
                .data
                .iter()
                .position(|item| item.as_ref().and_then(|item| item.name()) == Some(name))
            {
                return (Some(series), Some(series_index), Some(data_index));
            }
        } else if series.name.as_deref() == Some(name) {
            return (Some(series), Some(series_index), None);
        }
    }
    (None, None, None)
}

fn legend_entry_color(
    option: &EChartsOption,
    theme: &Theme,
    series: Option<&Series>,
    series_index: Option<usize>,
    data_index: Option<usize>,
    fallback_index: usize,
) -> String {
    match (series, series_index) {
        (Some(series), Some(series_index)) if series.kind() == "pie" => data_index
            .map(|data_index| data_color(option, theme, series, data_index))
            .unwrap_or_else(|| series_color(series, theme, series_index, option.color.as_deref())),
        (Some(series), Some(series_index)) if series.kind() == "radar" => data_index
            .map(|data_index| {
                crate::radar::radar_data_color(
                    option,
                    theme,
                    radar_data_index(option, series_index, data_index),
                )
            })
            .unwrap_or_else(|| series_color(series, theme, series_index, option.color.as_deref())),
        (Some(series), Some(series_index)) => {
            series_color(series, theme, series_index, option.color.as_deref())
        }
        _ => option
            .color
            .as_ref()
            .filter(|palette| !palette.is_empty())
            .map(|palette| palette[fallback_index % palette.len()].clone())
            .unwrap_or_else(|| theme.series_color(fallback_index).to_string()),
    }
}

/// `LineSeries#getLegendIcon` (`src/chart/line/LineSeries.ts`): the legend line
/// carries the series symbol, sized at 80% of the legend item height. An
/// `empty*` symbol gets a white fill with a series-coloured border; `none` is
/// drawn as a filled circle.
fn draw_legend_line_symbol(
    scene: &mut ChartScene,
    series: Option<&Series>,
    color: &str,
    center_x: f64,
    center_y: f64,
    item_height: f64,
) {
    let symbol = series
        .and_then(|series| series.symbol.as_deref())
        .unwrap_or("emptyCircle");
    let empty = symbol.starts_with("empty");
    let size = item_height * 0.8;
    scene.push(SceneCommand::Circle {
        cx: center_x,
        cy: center_y,
        r: size / 2.0,
        fill: Some(if empty {
            "#fff".to_string()
        } else {
            color.to_string()
        }),
        fill_opacity: None,
        stroke: empty.then(|| color.to_string()),
        stroke_width: if empty { 2.0 } else { 0.0 },
    });
}

/// A plain rectangle, as zrender's `Rect` with no radius (`M … L … Z`).
pub(crate) fn plain_rect_path(x: f64, y: f64, width: f64, height: f64) -> String {
    format!(
        "M{} {}L{} {}L{} {}L{} {}Z",
        num(x),
        num(y),
        num(x + width),
        num(y),
        num(x + width),
        num(y + height),
        num(x),
        num(y + height)
    )
}

/// ECharts' rounded legend icon (`M3.5 0L21.5 0A3.5 …`), emitted as a path so
/// the corner arcs survive without a transform.
pub(crate) fn rounded_rect_path(x: f64, y: f64, width: f64, height: f64, radius: f64) -> String {
    let r = radius.min(width / 2.0).min(height / 2.0);
    format!(
        "M{} {}L{} {}A{r} {r} 0 0 1 {} {}L{} {}A{r} {r} 0 0 1 {} {}L{} {}A{r} {r} 0 0 1 {} {}L{} {}A{r} {r} 0 0 1 {} {}",
        num(x + r),
        num(y),
        num(x + width - r),
        num(y),
        num(x + width),
        num(y + r),
        num(x + width),
        num(y + height - r),
        num(x + width - r),
        num(y + height),
        num(x + r),
        num(y + height),
        num(x),
        num(y + height - r),
        num(x),
        num(y + r),
        num(x + r),
        num(y),
    )
}

fn first_title(option: Option<&TitleOption>) -> Option<&Title> {
    match option? {
        TitleOption::One(title) => Some(title),
        TitleOption::Many(titles) => titles.first(),
    }
}

/// Paints every legend component; an array lists independent legends
/// (`LegendView.render`, one view per `legend` index).
fn draw_legends(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    match option.legend.as_ref() {
        Some(LegendOption::One(legend)) => {
            draw_legend(scene, legend, option, theme, viewport, measurer);
        }
        Some(LegendOption::Many(legends)) => {
            for legend in legends {
                draw_legend(scene, legend, option, theme, viewport, measurer);
            }
        }
        None => {}
    }
}

/// The legend icon family (`getDefaultLegendIcon`, `LegendView.ts`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LegendIcon {
    Line,
    RoundRect,
    Rect,
    Circle,
    Triangle,
    Diamond,
    /// A `path://` symbol; the raw path data lives on the legend entry.
    Path,
}

/// `legend.data[i].icon` wins over the series' own legend icon; `series`
/// selects the default (`LegendView._createItem`). `path://` symbols use the
/// ECharts path shape rather than falling back to a circle.
fn legend_icon(icon: Option<&str>, series: Option<&Series>) -> LegendIcon {
    match icon {
        Some("rect") => LegendIcon::Rect,
        Some("roundRect") => LegendIcon::RoundRect,
        Some("circle") | Some("emptyCircle") => LegendIcon::Circle,
        Some("triangle") => LegendIcon::Triangle,
        Some("diamond") => LegendIcon::Diamond,
        Some("line") => LegendIcon::Line,
        Some(icon) if symbol_path_data(icon).is_some() => LegendIcon::Path,
        _ => match series.map(Series::kind) {
            Some("bar") | Some("pie") | Some("radar") => LegendIcon::RoundRect,
            Some("scatter") => match series.and_then(|series| series.symbol.as_deref()) {
                Some("rect") => LegendIcon::Rect,
                Some("triangle") => LegendIcon::Triangle,
                Some("diamond") => LegendIcon::Diamond,
                Some(symbol) if symbol_path_data(symbol).is_some() => LegendIcon::Path,
                _ => LegendIcon::Circle,
            },
            _ => LegendIcon::Line,
        },
    }
}

/// Raw SVG path data for a `path://` legend icon. An explicit path in
/// `legend.data[i].icon` wins; otherwise a scatter entry uses its series symbol.
fn legend_path(
    icon: LegendIcon,
    explicit_icon: Option<&str>,
    series: Option<&Series>,
) -> Option<String> {
    if icon != LegendIcon::Path {
        return None;
    }
    if let Some(path) = explicit_icon.and_then(symbol_path_data) {
        return Some(path.to_string());
    }
    let series = series.filter(|series| series.kind() == "scatter")?;
    series
        .symbol
        .as_deref()
        .and_then(symbol_path_data)
        .map(str::to_string)
}

/// `legend.data[i].icon`, when it names a concrete icon.
fn entry_icon(value: &Value) -> Option<String> {
    value
        .get("icon")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|icon| !icon.is_empty() && *icon != "inherit")
        .map(str::to_string)
}

/// `legend.data[i].itemStyle.color`.
fn entry_color(value: &Value) -> Option<String> {
    value
        .get("itemStyle")
        .and_then(|style| style.get("color"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// CSS-style array normalization: `n` → `[n; 4]`, `[a, b]` → `[a, b, a, b]`,
/// `[a, b, c]` → `[a, b, c, b]` (`util/format.ts#normalizeCssArray`).
fn legend_padding(value: Option<&Value>) -> [f64; 4] {
    let single = |value: Option<&Value>| value.and_then(Value::as_f64);
    match value {
        Some(Value::Array(values)) => {
            let at = |index: usize| {
                values
                    .get(index)
                    .and_then(Value::as_f64)
                    .or_else(|| values.first().and_then(Value::as_f64))
                    .unwrap_or(0.0)
            };
            match values.len() {
                0 => [5.0; 4],
                1 => [at(0); 4],
                2 => [at(0), at(1), at(0), at(1)],
                3 => [at(0), at(1), at(2), at(1)],
                _ => [at(0), at(1), at(2), at(3)],
            }
        }
        other => [single(other).unwrap_or(5.0); 4],
    }
}

fn first_legend(option: Option<&LegendOption>) -> Option<&Legend> {
    match option? {
        LegendOption::One(legend) => Some(legend),
        LegendOption::Many(legends) => legends.first(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use echan_model::{Diagnostic, Phase};

    fn render(option: EChartsOption) -> ChartScene {
        layout(&option, &Theme::light(), Viewport::new(800.0, 600.0)).scene
    }

    fn sample_option() -> EChartsOption {
        serde_json::from_str(
            r##"{
                "xAxis": { "type": "category", "data": ["a", "b", "c", "d"] },
                "yAxis": { "type": "value" },
                "series": [{ "type": "line", "data": [1, 2, 3, 2], "symbol": "none" }]
            }"##,
        )
        .expect("sample option must parse")
    }

    #[test]
    fn hides_the_outermost_axis_label_when_it_overlaps() {
        // `AxisBuilder.ts#fixMinMaxLabelShow`: the pinned max labels sit ~8px
        // from their neighbours, closer than a 12px text box, so ECharts drops
        // the outermost one while keeping the min-side label that has room.
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "grid": { "top": 110, "bottom": 65, "left": 70, "right": 30 },
                "xAxis": { "type": "value", "min": -5.932235, "max": 6.299635 },
                "yAxis": { "type": "value", "min": 0, "max": 0.30788548 },
                "series": [{ "type": "line", "data": [[0, 0.1]] }]
            }"##,
        )
        .unwrap();
        let scene = layout(&option, &Theme::light(), Viewport::new(800.0, 500.0)).scene;
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"-5.932235"));
        assert!(!texts.contains(&"6.299635"));
        assert!(texts.contains(&"0.3"));
        assert!(!texts.contains(&"0.30788548"));
    }

    #[test]
    fn default_grid_matches_echarts() {
        let plot = resolve_plot(None, Viewport::new(800.0, 600.0));
        assert_eq!(plot.left, 120.0);
        assert_eq!(plot.right(), 720.0);
        assert_eq!(plot.top, 65.0);
        assert_eq!(plot.bottom(), 520.0);
    }

    #[test]
    fn line_points_match_reference_geometry() {
        let scene = render(sample_option());
        let line = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Path {
                    stroke: Some(stroke),
                    d,
                    ..
                } if stroke == "#5070dd" => Some(d.clone()),
                _ => None,
            })
            .expect("line path must exist");
        assert_eq!(line, "M195 368.333L345 216.667L495 65L645 216.667");
    }

    #[test]
    fn candlestick_body_and_wick_match_reference_geometry() {
        // `candlestickLayout.ts`: category band 150 → candle width 75, body
        // edges at x±37.5 with the wick snapped by `subPixelOptimize`.
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "xAxis": { "data": ["a", "b", "c", "d"] },
                "yAxis": {},
                "series": [{
                    "type": "candlestick",
                    "data": [[20, 34, 10, 38], [40, 35, 30, 50], [31, 38, 33, 44], [38, 15, 5, 42]]
                }]
            }"##,
        )
        .unwrap();
        let scene = layout(&option, &Theme::light(), Viewport::new(800.0, 500.0)).scene;
        let paths: Vec<(&str, &str)> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Path {
                    d,
                    fill: Some(fill),
                    ..
                } if d.contains('Z') => Some((d.as_str(), fill.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            paths[0],
            (
                "M157.5 178.6L232.5 178.6L232.5 278L157.5 278ZM194.5 150.2L194.5 178.6M194.5 349L194.5 278",
                "#eb5454"
            )
        );
        assert_eq!(paths[1].1, "#47b262");
    }

    #[test]
    fn category_labels_and_value_ticks_are_emitted() {
        let scene = render(sample_option());
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"a"));
        assert!(texts.contains(&"d"));
        assert!(texts.contains(&"0"));
        assert!(texts.contains(&"3"));
    }

    #[test]
    fn axes_without_type_or_data_default_to_value() {
        // `coord/axisModelCreator.ts#getAxisType`: an axis without `type`
        // defaults to `category` only when it declares `data`; otherwise it is
        // a value axis. Both axes are one-element arrays here, which ECharts
        // treats exactly like a single object.
        let data: Vec<String> = (0..30)
            .map(|index| {
                let x = -2.6 + index as f64 * 5.3 / 29.0;
                format!("[{x}, {}]", 0.1 * index as f64)
            })
            .collect();
        let option: EChartsOption = serde_json::from_str(&format!(
            r##"{{ "xAxis": [{{}}], "yAxis": [{{}}],
                  "series": [{{ "type": "scatter", "data": [{}] }}] }}"##,
            data.join(",")
        ))
        .unwrap();
        let scene = layout(&option, &Theme::light(), Viewport::new(800.0, 500.0)).scene;
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"-3"), "x labels: {texts:?}");
        assert!(texts.contains(&"3"), "x labels: {texts:?}");
        assert!(!texts.contains(&"30"), "category labels leaked: {texts:?}");
    }

    #[test]
    fn polar_geometry_matches_echarts() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "polar": { "center": ["50%", "55%"], "radius": "75%" },
                "angleAxis": { "type": "value", "min": -180, "max": 180,
                               "interval": 30, "startAngle": 180, "clockwise": false,
                               "axisLabel": { "formatter": "{value}°" } },
                "radiusAxis": { "type": "value", "min": 0, "max": 1 },
                "series": [{ "type": "line", "coordinateSystem": "polar",
                             "symbol": "none", "data": [[1, 0], [0.5, 90]] }]
            }"##,
        )
        .expect("polar option must parse");
        let result = layout(&option, &Theme::light(), Viewport::new(800.0, 500.0));
        assert!(result.diagnostics.is_empty());
        let scene = result.scene;

        let text_at = |needle: &str| {
            scene.commands.iter().find_map(|command| match command {
                SceneCommand::Text { text, x, y, .. } if text == needle => Some((*x, *y)),
                _ => None,
            })
        };
        // `polarCreator.ts#resizePolar`: center ["50%","55%"] of 800x500, and
        // `radius: "75%"` of size = min(800, 500) / 2 -> outer radius 187.5.
        let (x, y) = text_at("-180°").expect("angle label");
        assert!((x - 204.5).abs() < 1e-6 && (y - 275.0).abs() < 1e-6);
        let (x, y) = text_at("0°").expect("angle label");
        assert!((x - 595.5).abs() < 1e-6 && (y - 275.0).abs() < 1e-6);
        // Labels below the centre are top-aligned: central baseline + 6 px.
        let (x, y) = text_at("-90°").expect("angle label");
        assert!((x - 400.0).abs() < 1e-6 && (y - 476.5).abs() < 1e-6);

        let line = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Path {
                    stroke: Some(stroke),
                    d,
                    ..
                } if stroke == "#5070dd" && d.contains('L') => Some(d.clone()),
                _ => None,
            })
            .expect("polar line path");
        // (radius 1, angle 0) -> (587.5, 275); (radius 0.5, angle 90) -> (400, 181.25).
        assert_eq!(line, "M587.5 275L400 181.25");
    }

    #[test]
    fn hidden_axis_paints_nothing_but_keeps_the_series_geometry() {
        let with_axis = |show: bool| {
            layout(
                &serde_json::from_str::<EChartsOption>(&format!(
                    r##"{{
                        "xAxis": {{ "type": "value", "min": -1, "max": 1 }},
                        "yAxis": {{ "type": "value", "min": -1, "max": 1, "show": {show} }},
                        "series": [{{ "type": "line", "symbol": "none",
                                      "data": [[-1, -1], [0, 1], [1, -1]] }}]
                    }}"##
                ))
                .unwrap(),
                &Theme::light(),
                Viewport::new(800.0, 600.0),
            )
            .scene
        };
        let visible = with_axis(true);
        let hidden = with_axis(false);

        let strokes = |scene: &ChartScene, color: &str| {
            scene
                .commands
                .iter()
                .filter(|command| {
                    matches!(command, SceneCommand::Path { stroke: Some(stroke), .. } if stroke == color)
                })
                .count()
        };
        // Each axis contributes one line plus five ticks in the axis colour
        // (12 strokes); hiding the y axis leaves the six x-axis strokes.
        assert_eq!(strokes(&visible, "#54555a"), 12);
        assert_eq!(strokes(&hidden, "#54555a"), 6);
        assert!(strokes(&hidden, "#dbdee4") < strokes(&visible, "#dbdee4"));

        // The scale still yields five ticks; only the x axis shows them.
        let labels = |scene: &ChartScene| {
            scene
                .commands
                .iter()
                .filter(
                    |command| matches!(command, SceneCommand::Text { text, .. } if text == "-0.5"),
                )
                .count()
        };
        assert_eq!(labels(&visible), 2);
        assert_eq!(labels(&hidden), 1);

        // Series geometry is untouched: the axis only stops painting.
        let series_path = |scene: &ChartScene| {
            scene
                .commands
                .iter()
                .find_map(|command| match command {
                    SceneCommand::Path {
                        stroke: Some(stroke),
                        d,
                        ..
                    } if stroke == "#5070dd" => Some(d.clone()),
                    _ => None,
                })
                .expect("series path")
        };
        assert_eq!(series_path(&visible), series_path(&hidden));
    }

    #[test]
    fn contains_no_layout_diagnostic_once_p0_is_implemented() {
        let result = layout(
            &sample_option(),
            &Theme::light(),
            Viewport::new(800.0, 600.0),
        );
        assert!(result.diagnostics.is_empty());
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|diagnostic: &Diagnostic| diagnostic.phase == Some(Phase::P0))
        );
    }

    #[test]
    fn smooth_line_uses_cubic_segments() {
        let mut option = sample_option();
        option.series[0].smooth = Some(Smooth::Bool(true));
        let scene = render(option);
        let line = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Path {
                    d,
                    stroke: Some(stroke),
                    ..
                } if stroke == "#5070dd" => Some(d.clone()),
                _ => None,
            })
            .expect("line path must exist");
        assert!(line.contains('C'));
    }

    #[test]
    fn value_axes_cross_at_zero_and_labels_stay_on_the_grid_edge() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "xAxis": { "type": "value", "min": -1, "max": 1 },
                "yAxis": { "type": "value", "min": -1, "max": 1 },
                "series": [{ "type": "scatter", "data": [[0.2, 0.4]] }]
            }"##,
        )
        .expect("value/value option must parse");
        let scene = render(option);
        let paths: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Path {
                    d,
                    stroke: Some(stroke),
                    ..
                } if stroke == "#54555a" => Some(d.as_str()),
                _ => None,
            })
            .collect();
        // Default 800x600 grid: x 120..720, y 65..520; zero is the plot centre.
        assert!(paths.contains(&"M420.5 520L420.5 65"));
        assert!(paths.contains(&"M120 292.5L720 292.5"));
        let labels: Vec<(f64, f64)> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { x, y, text, .. } if text == "-1" || text == "1" => {
                    Some((*x, *y))
                }
                _ => None,
            })
            .collect();
        // Axis labels stay on the grid edge, not next to the zero-crossing line.
        assert!(labels.iter().any(|(x, _)| *x == 112.0));
        assert!(labels.iter().any(|(_, y)| *y == 534.0));
    }

    #[test]
    fn value_axis_bars_use_the_minimum_data_gap() {
        // `barGrid.ts#makeColumnLayout`: band = axis span / scale span * minGap.
        // Here 600 px over 10 units with a 1-unit gap gives a 60 px band and a
        // 30 px bar at `barWidth: "50%"`, centred on x = 1.
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "xAxis": { "type": "value", "min": 0, "max": 10 },
                "yAxis": { "type": "value" },
                "series": [{
                    "type": "bar",
                    "barWidth": "50%",
                    "data": [[1, 3], [2, 5], [5, 2]]
                }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let (x, width) = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Rect { x, width, .. } => Some((*x, *width)),
                _ => None,
            })
            .expect("bar rect");
        assert!((width - 30.0).abs() < 1e-6, "width was {width}");
        assert!((x - 165.0).abs() < 1e-6, "x was {x}");
    }

    #[test]
    fn bars_get_a_band_based_width() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "type": "bar", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let rect = scene.commands.iter().find_map(|command| match command {
            SceneCommand::Rect { width, .. } => Some(*width),
            _ => None,
        });
        assert!(rect.expect("bar rect") > 0.0);
    }

    fn bar_width_of(option: &str) -> f64 {
        let option: EChartsOption = serde_json::from_str(option).unwrap();
        render(option)
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Rect { width, .. } => Some(*width),
                _ => None,
            })
            .expect("bar rect")
    }

    #[test]
    fn series_z_reorders_the_paint_pass() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "xAxis": { "type": "category", "data": ["a", "b", "c"] },
                "yAxis": { "type": "value" },
                "series": [
                    { "type": "line", "data": [3, 1, 3], "areaStyle": {}, "z": 10 },
                    { "type": "line", "data": [1, 3, 1], "areaStyle": {}, "z": 1 }
                ]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let fills: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Path {
                    fill: Some(fill), ..
                } => Some(fill.as_str()),
                _ => None,
            })
            .collect();
        // The first series carries z=10, so it paints last.
        assert_eq!(fills.last().copied(), Some("#5070dd"));
        assert_eq!(fills.first().copied(), Some("#b6d634"));
    }

    #[test]
    fn bar_category_gap_zero_uses_the_whole_band() {
        let default = bar_width_of(
            r##"{
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "type": "bar", "data": [1, 2] }]
            }"##,
        );
        let zero = bar_width_of(
            r##"{
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "type": "bar", "barCategoryGap": "0%", "data": [1, 2] }]
            }"##,
        );
        assert!((default - 207.0).abs() < 1e-6, "default width {default}");
        assert!((zero - 300.0).abs() < 1e-6, "zero-gap width {zero}");
    }

    #[test]
    fn bar_width_one_hundred_percent_wins_over_the_category_gap() {
        // The histogram bar consumes the whole value-axis band first, so the
        // category gap cannot shrink it (`barGrid.ts#makeColumnLayout`).
        let width = bar_width_of(
            r##"{
                "xAxis": { "type": "value", "min": 0, "max": 10 },
                "yAxis": { "type": "value" },
                "series": [{
                    "type": "bar",
                    "barWidth": "100%",
                    "barCategoryGap": "50%",
                    "barGap": "0%",
                    "data": [[1, 3], [2, 5], [5, 2]]
                }]
            }"##,
        );
        assert!((width - 60.0).abs() < 1e-6, "width was {width}");
    }

    #[test]
    fn title_and_legend_are_emitted() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "title": { "text": "Load", "left": "center" },
                "legend": { "data": ["CPU"], "top": 5 },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "CPU", "type": "line", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Load"));
        assert!(texts.contains(&"CPU"));
    }

    #[test]
    fn legend_data_objects_use_their_name() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": {
                    "data": [{ "name": "CPU", "icon": "rect", "itemStyle": { "color": "#19552D" } }]
                },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "CPU", "type": "line", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"CPU"));
        assert!(!texts.contains(&"-"));
    }

    fn legend_texts(scene: &ChartScene) -> Vec<(&str, f64)> {
        scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, y, .. } => Some((text.as_str(), *y)),
                _ => None,
            })
            .collect()
    }

    /// The `M x y …` origin and width of a plain-rect or rounded box path.
    fn box_of(d: &str) -> (f64, f64, f64, f64) {
        let numbers: Vec<f64> = d
            .split(|character: char| {
                !character.is_ascii_digit() && character != '.' && character != '-'
            })
            .filter(|token| !token.is_empty())
            .filter_map(|token| token.parse().ok())
            .collect();
        let (x, y) = (numbers[0], numbers[1]);
        let width = numbers[2..]
            .iter()
            .step_by(2)
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            - numbers[0];
        let height = numbers[2..]
            .iter()
            .skip(1)
            .step_by(2)
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            - numbers[1];
        (x, y, width, height)
    }

    #[test]
    fn a_legend_array_paints_every_row() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": [
                    { "top": 62, "padding": [4, 10], "borderWidth": 1,
                      "borderColor": "#5555aa", "backgroundColor": "rgba(26,26,46,0.8)",
                      "data": [{ "name": "A", "icon": "rect", "itemStyle": { "color": "#19552D" } }] },
                    { "top": 90, "data": [{ "name": "B" }] }
                ],
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [
                    { "name": "A", "type": "line", "data": [1, 2] },
                    { "name": "B", "type": "line", "data": [2, 1] }
                ]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let texts = legend_texts(&scene);
        let a = texts.iter().find(|(text, _)| *text == "A").expect("A");
        let b = texts.iter().find(|(text, _)| *text == "B").expect("B");
        assert!(a.1 < b.1, "A at {} B at {}", a.1, b.1);
        let boxes = scene
            .commands
            .iter()
            .filter(|command| matches!(command, SceneCommand::Path { fill: Some(fill), .. } if fill.starts_with("rgb(26,26,46)")))
            .count();
        assert_eq!(boxes, 1);
    }

    #[test]
    fn a_legend_background_box_wraps_the_content() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "top": 62, "backgroundColor": "#16213e", "borderWidth": 1,
                            "borderColor": "#5555aa", "padding": [4, 10],
                            "data": ["A"] },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "A", "type": "bar", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let box_index = scene
            .commands
            .iter()
            .position(|command| matches!(command, SceneCommand::Path { fill: Some(fill), .. } if fill == "#16213e"))
            .expect("background box");
        let text_index = scene
            .commands
            .iter()
            .position(|command| matches!(command, SceneCommand::Text { text, .. } if text == "A"))
            .expect("legend text");
        assert!(box_index < text_index, "the box paints behind the entries");
        let SceneCommand::Path {
            d,
            stroke,
            stroke_width,
            ..
        } = &scene.commands[box_index]
        else {
            panic!("box path");
        };
        assert_eq!(stroke.as_deref(), Some("#5555aa"));
        assert_eq!(*stroke_width, 1.0);
        let (x, y, width, height) = box_of(d);

        let default: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "top": 62, "backgroundColor": "#16213e",
                            "data": ["A"] },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "A", "type": "bar", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(default);
        let d = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Path {
                    fill: Some(fill),
                    d,
                    ..
                } if fill == "#16213e" => Some(d.as_str()),
                _ => None,
            })
            .expect("default box");
        let (dx, dy, dwidth, dheight) = box_of(d);
        // `padding: [4, 10]` against the default 5: the box's top edge stays
        // at `top` (the padding cancels), its left edge moves 5 px out, it is
        // 10 px wider and 2 px shorter (8 vertical vs 10).
        assert!((x - (dx - 5.0)).abs() < 1e-6, "{x} vs {dx}");
        assert!((y - dy).abs() < 1e-6, "{y} vs {dy}");
        assert!(
            (width - (dwidth + 10.0)).abs() < 1e-6,
            "{width} vs {dwidth}"
        );
        assert!(
            (height - (dheight - 2.0)).abs() < 1e-6,
            "{height} vs {dheight}"
        );
    }

    #[test]
    fn a_disabled_legend_row_paints_nothing() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": [
                    { "show": false, "data": ["A"] },
                    { "top": 90, "data": ["B"] }
                ],
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [
                    { "name": "A", "type": "line", "data": [1, 2] },
                    { "name": "B", "type": "line", "data": [2, 1] }
                ]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let texts: Vec<&str> = legend_texts(&scene)
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert!(texts.contains(&"B"));
        assert!(!texts.contains(&"A"));
    }

    #[test]
    fn an_unmatched_legend_entry_paints_nothing() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["ghost", "CPU"] },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "CPU", "type": "bar", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let texts: Vec<&str> = legend_texts(&scene)
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert_eq!(
            texts.iter().filter(|text| **text == "CPU").count(),
            1,
            "the matched entry paints once"
        );
        assert!(!texts.contains(&"ghost"), "the unmatched entry is skipped");
    }

    #[test]
    fn per_entry_icon_and_colour_win_over_the_series() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": {
                    "data": [{ "name": "CPU", "icon": "rect", "itemStyle": { "color": "#19552D" } }]
                },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "CPU", "type": "line", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let rect = scene.commands.iter().find_map(|command| match command {
            SceneCommand::Path {
                fill: Some(fill),
                d,
                ..
            } if fill == "#19552D" && !d.contains('A') => Some(d.as_str()),
            _ => None,
        });
        assert!(rect.is_some(), "no plain rect icon in the scene");
    }

    #[test]
    fn line_legend_draws_the_series_symbol_not_only_the_stroke() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["CPU"] },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "CPU", "type": "line", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        // `LineSeries#getLegendIcon`: 80% of the 14px item height, white fill,
        // series-coloured border.
        let symbol = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Circle {
                    fill: Some(fill),
                    stroke: Some(stroke),
                    r,
                    ..
                } if fill == "#fff" && stroke == "#5070dd" && (*r - 5.6).abs() < 1e-6 => Some(*r),
                _ => None,
            })
            .expect("line legend must draw its symbol");
        assert!((symbol - 5.6).abs() < 1e-9);
    }

    #[test]
    fn title_is_bold_by_default_and_honours_the_override() {
        let scene = render(
            serde_json::from_str(
                r##"{
                    "title": { "text": "Load" },
                    "xAxis": { "type": "category", "data": ["a"] },
                    "yAxis": { "type": "value" },
                    "series": [{ "type": "line", "data": [1] }]
                }"##,
            )
            .unwrap(),
        );
        let weight = |scene: &ChartScene| {
            scene
                .commands
                .iter()
                .find_map(|command| match command {
                    SceneCommand::Text {
                        text, font_weight, ..
                    } if text == "Load" => font_weight.clone(),
                    _ => None,
                })
                .expect("title text")
        };
        // `TitleModel.defaultOption` pins `fontWeight: 'bold'`.
        assert_eq!(weight(&scene), "bold");

        let light = render(
            serde_json::from_str(
                r##"{
                    "title": { "text": "Load", "textStyle": { "fontWeight": "normal" } },
                    "xAxis": { "type": "category", "data": ["a"] },
                    "yAxis": { "type": "value" },
                    "series": [{ "type": "line", "data": [1] }]
                }"##,
            )
            .unwrap(),
        );
        assert_eq!(weight(&light), "normal");
    }

    #[test]
    fn legend_defaults_to_the_echarts_6_bottom_offset() {
        // `LegendModel.defaultOption`: `bottom: tokens.size.m` (15), `padding: 5`,
        // `itemHeight: 14` -> the item top sits at `height - 15 - 5 - 14`.
        // Captured with the pinned ECharts 6.0.0 SSR renderer at 800x500: the
        // legend text centre lands on y=473.4.
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["CPU"] },
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "name": "CPU", "type": "line", "data": [1, 2] }]
            }"##,
        )
        .unwrap();
        let scene = layout(&option, &Theme::light(), Viewport::new(800.0, 500.0)).scene;
        let y = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Text { text, y, .. } if text == "CPU" => Some(*y),
                _ => None,
            })
            .expect("legend text");
        assert!((y - 473.4).abs() < 1e-6, "legend text y = {y}");
    }

    #[test]
    fn legend_advance_matches_box_layout_for_mixed_icon_types() {
        // Captured with the pinned ECharts 6.0.0 SSR renderer at 800x500.
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["L", "B", "S"], "top": 5 },
                "xAxis": { "type": "category", "data": ["a", "b", "c"] },
                "yAxis": { "type": "value" },
                "series": [
                    { "name": "L", "type": "line", "data": [1, 3, 2] },
                    { "name": "B", "type": "bar", "data": [2, 1, 3] },
                    { "name": "S", "type": "scatter", "data": [[0, 1], [1, 2], [2, 3]] }
                ]
            }"##,
        )
        .unwrap();
        let scene = layout(&option, &Theme::light(), Viewport::new(800.0, 500.0)).scene;
        let mut positions: Vec<(&str, f64)> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, x, y, .. }
                    if matches!(text.as_str(), "L" | "B" | "S") && (*y - 17.0).abs() < 1e-9 =>
                {
                    Some((text.as_str(), *x))
                }
                _ => None,
            })
            .collect();
        positions.sort_by(|left, right| left.0.cmp(right.0));
        // `boxLayout` advances by bounding box: the line icon starts at -1 (its
        // 2px stroke), the bar icon at 0, and the scatter circle at 5.5, so the
        // gaps between icons are not uniform.
        for (name, expected) in [("B", 413.57), ("L", 368.85), ("S", 454.11)] {
            let actual = positions
                .iter()
                .find(|(text, _)| *text == name)
                .map(|(_, x)| *x)
                .expect("legend text must exist");
            assert!(
                (actual - expected).abs() < 0.05,
                "legend item {name}: expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn scatter_legend_uses_the_full_item_height_for_its_circle() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["pts"] },
                "xAxis": { "type": "value" },
                "yAxis": { "type": "value" },
                "series": [{
                    "name": "pts",
                    "type": "scatter",
                    "data": [[0, 0], [1, 1]]
                }]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let radius = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Circle {
                    fill: Some(fill),
                    r,
                    ..
                } if fill == "#5070dd" && (*r - 7.0).abs() < 1e-6 => Some(*r),
                _ => None,
            })
            .expect("scatter legend must draw a circle");
        // `symbolShapeMakers.circle`: min(25, 14) / 2.
        assert!((radius - 7.0).abs() < 1e-9);
    }

    #[test]
    fn scatter_symbol_shapes_use_scaled_unit_paths_and_legend_icons() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["box", "tri", "dia"] },
                "xAxis": { "type": "value", "min": 0, "max": 2 },
                "yAxis": { "type": "value", "min": 0, "max": 2 },
                "series": [
                    {
                        "name": "box",
                        "type": "scatter",
                        "symbol": "rect",
                        "symbolSize": 7,
                        "itemStyle": {
                            "color": "transparent",
                            "borderColor": "#ff0014",
                            "borderWidth": 2
                        },
                        "data": [[1, 1]]
                    },
                    {
                        "name": "tri",
                        "type": "scatter",
                        "symbol": "triangle",
                        "symbolSize": 7,
                        "itemStyle": {
                            "color": "transparent",
                            "borderColor": "#0000ff",
                            "borderWidth": 2
                        },
                        "data": [[1, 2]]
                    },
                    {
                        "name": "dia",
                        "type": "scatter",
                        "symbol": "diamond",
                        "symbolSize": [8, 2],
                        "itemStyle": {
                            "color": "transparent",
                            "borderColor": "#00aa00",
                            "borderWidth": 2
                        },
                        "data": [[2, 1]]
                    }
                ]
            }"##,
        )
        .unwrap();
        let scene = render(option);
        let rect: Vec<_> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::PathStyled {
                    d,
                    transform: Some(transform),
                    stroke: Some(stroke),
                    stroke_width,
                    ..
                } if d == "M-1 -1l2 0l0 2l-2 0Z" && stroke == "#ff0014" => {
                    Some((*transform, *stroke_width))
                }
                _ => None,
            })
            .collect();
        assert_eq!(rect.len(), 1, "one rect scatter point marker");
        assert_eq!(rect[0].0[0], 3.5);
        assert_eq!(rect[0].0[3], 3.5);
        assert!((rect[0].1 - 2.0 / 3.5).abs() < 1e-12);

        let triangle: Vec<_> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::PathStyled {
                    d,
                    transform: Some(transform),
                    stroke: Some(stroke),
                    ..
                } if d == "M0 -1L1 1L-1 1Z" && stroke == "#0000ff" => Some(*transform),
                _ => None,
            })
            .collect();
        assert_eq!(triangle.len(), 1, "one triangle scatter point marker");
        assert_eq!(triangle[0][0], 3.5);

        // A non-uniform symbol scales its stroke by zrender's line scale
        // (`sqrt(|sx * sy|)`), not by the larger axis alone.
        let diamond: Vec<_> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::PathStyled {
                    d,
                    transform: Some(transform),
                    stroke: Some(stroke),
                    stroke_width,
                    ..
                } if d == "M0 -1L1 0L0 1L-1 0Z" && stroke == "#00aa00" => {
                    Some((*transform, *stroke_width))
                }
                _ => None,
            })
            .collect();
        assert_eq!(diamond.len(), 1, "one diamond scatter point marker");
        assert_eq!((diamond[0].0[0], diamond[0].0[3]), (4.0, 1.0));
        assert!((diamond[0].1 - 1.0).abs() < 1e-12);

        // Legend icons follow the series symbol: a stroked rect, triangle and
        // diamond with the same vertex counts as their point markers.
        let legend_rect = scene.commands.iter().any(|command| match command {
            SceneCommand::Path {
                d,
                stroke: Some(stroke),
                fill: None,
                stroke_width,
                ..
            } => stroke == "#ff0014" && *stroke_width == 2.0 && d.matches('L').count() == 3,
            _ => false,
        });
        assert!(legend_rect, "rect legend icon");
        let legend_triangle = scene.commands.iter().any(|command| match command {
            SceneCommand::Path {
                d,
                stroke: Some(stroke),
                fill: None,
                stroke_width,
                ..
            } => stroke == "#0000ff" && *stroke_width == 2.0 && d.matches('L').count() == 2,
            _ => false,
        });
        assert!(legend_triangle, "triangle legend icon");
        let legend_diamond = scene.commands.iter().any(|command| match command {
            SceneCommand::Path {
                d,
                stroke: Some(stroke),
                fill: None,
                stroke_width,
                ..
            } => stroke == "#00aa00" && *stroke_width == 2.0 && d.matches('L').count() == 3,
            _ => false,
        });
        assert!(legend_diamond, "diamond legend icon");
    }

    #[test]
    fn scatter_path_symbols_use_transformed_paths_and_matching_legend_icons() {
        let option: EChartsOption = serde_json::from_str(
            r##"{
                "legend": { "data": ["inv"] },
                "xAxis": { "type": "value", "min": 0, "max": 2 },
                "yAxis": { "type": "value", "min": 0, "max": 2 },
                "series": [
                    {
                        "name": "inv",
                        "type": "scatter",
                        "symbol": "path://M0,10 L10,-10 L-10,-10 Z",
                        "symbolSize": 7,
                        "itemStyle": {
                            "color": "transparent",
                            "borderColor": "#ff6600",
                            "borderWidth": 2
                        },
                        "data": [[1, 1]]
                    },
                    {
                        "name": "bad",
                        "type": "scatter",
                        "symbol": "path://M0,0 L0,0",
                        "symbolSize": 7,
                        "itemStyle": { "color": "#00aa00" },
                        "data": [[1, 1]]
                    }
                ]
            }"##,
        )
        .unwrap();
        let scene = render(option);

        // `createSymbol(..., -1, -1, 2, 2)` with scatter's default `cover`
        // layout maps the pt 11 path to the unit box, then `symbolSize / 2`
        // scales the point marker and divides the stroke by zrender's line
        // scale (`sqrt(3.5 * 3.5) = 3.5`).
        let point = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::PathStyled {
                    d,
                    fill,
                    stroke,
                    stroke_width,
                    transform: Some(transform),
                    ..
                } if d == "M0 1L1 -1L-1 -1Z" => Some((*transform, fill, stroke, *stroke_width)),
                _ => None,
            })
            .expect("path scatter point marker");
        assert_eq!((point.0[0], point.0[3]), (3.5, 3.5));
        assert_eq!(point.1, &None);
        assert_eq!(point.2.as_deref(), Some("#ff6600"));
        assert!((point.3 - 2.0 / 3.5).abs() < 1e-12);

        // An invalid path must be skipped, never rendered as a circle.
        assert!(!scene.commands.iter().any(|command| match command {
            SceneCommand::Circle {
                fill: Some(fill), ..
            } => fill == "#00aa00",
            SceneCommand::PathStyled {
                fill: Some(fill), ..
            } => fill == "#00aa00",
            SceneCommand::Path {
                fill: Some(fill), ..
            } => fill == "#00aa00",
            _ => false,
        }));

        // `LegendModel.defaultOption.symbolKeepAspect` is true: the inverted
        // triangle keeps a square 14x14 box centered in the 25x14 legend item,
        // so its apex is at the item center and the top edge is 14 wide.
        let legend_path = scene
            .commands
            .iter()
            .find_map(|command| match command {
                SceneCommand::Path {
                    d,
                    fill: None,
                    stroke: Some(stroke),
                    stroke_width,
                    ..
                } if stroke == "#ff6600" && (*stroke_width - 2.0).abs() < 1e-12 => Some(d.as_str()),
                _ => None,
            })
            .expect("path legend icon");
        let vertices: Vec<(f64, f64)> = legend_path
            .split(['M', 'L', 'Z'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut values = part.split_whitespace();
                (
                    values.next().unwrap().parse().unwrap(),
                    values.next().unwrap().parse().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            vertices.len(),
            3,
            "inverted triangle legend vertices: {legend_path}"
        );
        assert!((vertices[1].0 - vertices[0].0 - 7.0).abs() < 1e-9);
        assert!((vertices[1].1 - vertices[0].1 + 14.0).abs() < 1e-9);
        assert!((vertices[2].0 - vertices[1].0 + 14.0).abs() < 1e-9);
        assert!((vertices[2].1 - vertices[1].1).abs() < 1e-9);
    }

    #[test]
    fn pie_and_gauge_series_share_one_document() {
        // Regression: the pie branch used to return before the gauge branch,
        // so a pie + gauge option rendered only the pie.
        let scene = render(
            serde_json::from_str(
                r##"{
                    "series": [
                        { "type": "pie", "center": ["28%", "55%"],
                          "radius": ["35%", "55%"],
                          "data": [
                            { "value": 45, "name": "Direct" },
                            { "value": 30, "name": "Organique" },
                            { "value": 25, "name": "Partenaires" }
                          ] },
                        { "type": "gauge", "center": ["72%", "55%"], "radius": "55%",
                          "data": [{ "value": 78, "name": "Score" }] }
                    ]
                }"##,
            )
            .unwrap(),
        );
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        // Pie labels and gauge detail/title are both present.
        assert!(texts.contains(&"Direct"), "pie labels missing: {texts:?}");
        assert!(texts.contains(&"Score"), "gauge title missing: {texts:?}");
        assert!(texts.contains(&"78"), "gauge detail missing: {texts:?}");
    }

    #[test]
    fn transparent_background_stays_transparent() {
        let result = layout(
            &EChartsOption::default(),
            &Theme::deck_dark(),
            Viewport::new(640.0, 360.0),
        );
        assert!(result.scene.background.is_none());
        assert_eq!(result.scene.viewport, Viewport::new(640.0, 360.0));
    }

    fn heatmap_option() -> EChartsOption {
        serde_json::from_str(
            r##"{
                "grid": { "top": 60, "bottom": 110, "left": 80, "right": 30 },
                "xAxis": {
                    "type": "category",
                    "data": ["a", "b"],
                    "splitArea": { "show": true }
                },
                "yAxis": {
                    "type": "category",
                    "data": ["c", "d", "e"],
                    "splitArea": { "show": true }
                },
                "visualMap": {
                    "min": 0,
                    "max": 100,
                    "orient": "horizontal",
                    "left": "center",
                    "bottom": 15,
                    "calculable": true,
                    "inRange": { "color": ["#e0f3f8", "#a50026"] }
                },
                "series": [{
                    "type": "heatmap",
                    "data": [[0, 0, 0], [1, 0, 50], [0, 1, 100], [1, 1, 25]],
                    "label": { "show": true }
                }]
            }"##,
        )
        .expect("heatmap option must parse")
    }

    #[test]
    fn heatmap_cells_are_centred_on_category_points() {
        // `HeatmapView.ts#_renderOnGridLike`: `width = band + 0.5`, centred on
        // the category coordinate.
        let scene = layout(
            &heatmap_option(),
            &Theme::light(),
            Viewport::new(800.0, 500.0),
        )
        .scene;
        let cells: Vec<(f64, f64, f64, f64, String)> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Rect {
                    x,
                    y,
                    width,
                    height,
                    fill: Some(fill),
                    ..
                } if (*width - 345.5).abs() < 1e-9 => Some((*x, *y, *width, *height, fill.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(cells.len(), 4, "one rect per heatmap point");
        // x band = 690 / 2, y band = 330 / 3; cells grow by 0.5.
        assert!((cells[0].2 - 345.5).abs() < 1e-9);
        assert!((cells[0].3 - 110.5).abs() < 1e-9);
        // First point (0, 0) is the bottom-left cell: category y grows upward.
        assert!((cells[0].0 - (80.0 - 0.25)).abs() < 1e-9);
        assert!((cells[0].1 - 279.75).abs() < 1e-9);
        // The ramp endpoints and midpoint follow the visualMap colour stops.
        assert_eq!(cells[0].4, "rgb(224,243,248)");
        assert_eq!(cells[1].4, "rgb(195,122,143)");
        assert_eq!(cells[2].4, "rgb(165,0,38)");
    }

    #[test]
    fn heatmap_split_area_draws_one_band_per_category() {
        let scene = layout(
            &heatmap_option(),
            &Theme::light(),
            Viewport::new(800.0, 500.0),
        )
        .scene;
        let bands: Vec<(f64, f64, Option<f64>)> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Rect {
                    x,
                    y,
                    width,
                    height,
                    fill_opacity,
                    ..
                } if (*width - 690.0).abs() < 1e-9 || (*height - 330.0).abs() < 1e-9 => {
                    Some((*x, *y, *fill_opacity))
                }
                _ => None,
            })
            .collect();
        // Three y bands then two x bands, alternating tint/transparent.
        assert_eq!(bands.len(), 5);
        assert_eq!(bands[0].2, Some(0.5));
        assert_eq!(bands[1].2, Some(0.0));
        assert_eq!(bands[3].2, Some(0.5));
        assert_eq!(bands[4].2, Some(0.0));
    }

    #[test]
    fn visual_map_draws_gradient_handles_and_end_labels() {
        let scene = layout(
            &heatmap_option(),
            &Theme::light(),
            Viewport::new(800.0, 500.0),
        )
        .scene;
        let gradients = scene
            .commands
            .iter()
            .filter(|command| matches!(command, SceneCommand::GradientPath { .. }))
            .count();
        assert_eq!(gradients, 1, "one gradient bar");
        let handles = scene
            .commands
            .iter()
            .filter(|command| match command {
                SceneCommand::Path { stroke, .. } => stroke.as_deref() == Some("#fff"),
                _ => false,
            })
            .count();
        assert_eq!(handles, 2, "one handle pill per end");
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"0"));
        assert!(texts.contains(&"100"));
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;

    #[test]
    fn contrast_label_colors_follow_zrender_luminance() {
        assert_eq!(inside_label_fill("#5070dd"), "#eee");
        assert_eq!(inside_label_fill("#ffd10a"), "#333");
        assert_eq!(inside_label_fill("#101010"), "#ccc");
        assert!((parse_lum("#5070dd") - 0.4504).abs() < 0.01);
        assert!((parse_lum("rgba(255,255,255,0.5)") - 0.5).abs() < 0.01);
    }
}
