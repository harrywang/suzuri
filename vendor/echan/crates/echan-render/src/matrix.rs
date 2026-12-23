// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Matrix coordinate system: layout and component painting.
//!
//! Geometry follows the pinned ECharts 6.0.0 sources:
//!
//! * `src/coord/matrix/Matrix.ts` (`_resize`, `layOutUnitsOnDimension`,
//!   `layOutDimCellsRestInfoByUnit`, `xyLocatorRangeToRectOneDim`);
//! * `src/coord/matrix/MatrixDim.ts` (`resetLayoutIterator`,
//!   `getUnitLayoutInfo`, level/cell unit sizes);
//! * `src/coord/matrix/MatrixModel.ts` (defaults: 10% margins, `levelSize`,
//!   `size`, label/item-style defaults) and
//!   `src/coord/matrix/MatrixBodyCorner.ts` (body/corner cells, merges);
//! * `src/component/matrix/MatrixView.ts` (cell rects, sub-pixel
//!   optimization, labels, divider lines, outer border).
//!
//! A matrix cell rectangle is also the reference container of a `grid` whose
//! `coordinateSystem` is `"matrix"` (`Grid.ts#resize` calls
//! `createBoxLayoutReference`), so [`grid_rect`] exposes those rects to the
//! Cartesian layout.

use echan_model::{
    Grid, Length, Matrix, MatrixBodyCell, MatrixDimension, MatrixLabel, Position, Theme,
};
use serde_json::Value;

use crate::painter::{TextMeasurer, num};
use crate::scene::{Anchor, ChartScene, SceneCommand, TextBaseline, Viewport};

/// An axis-aligned rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }
}

/// Which part of the matrix a laid-out cell belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    XHeader,
    YHeader,
    Body,
    Corner,
}

/// One cell ready to paint.
#[derive(Debug, Clone)]
pub struct Cell {
    pub kind: CellKind,
    pub rect: Rect,
    pub value: Option<String>,
    /// Cell-level label; the section label is inherited at paint time.
    pub label: Option<MatrixLabel>,
}

/// A resolved matrix component.
#[derive(Debug, Clone)]
pub struct MatrixLayout {
    pub rect: Rect,
    /// Leaf cells along x: `(offset, size)`.
    x_leaves: Vec<(f64, f64)>,
    /// Leaf cells along y.
    y_leaves: Vec<(f64, f64)>,
    /// Header levels of `matrix.y` (thicknesses along x).
    y_levels: Vec<(f64, f64)>,
    /// Header levels of `matrix.x` (thicknesses along y).
    x_levels: Vec<(f64, f64)>,
    /// Leaf values, used to resolve string locators.
    x_values: Vec<String>,
    y_values: Vec<String>,
    /// Cells to paint, in z-order.
    pub cells: Vec<Cell>,
    /// Merged body ranges as `(x0, y0, x1, y1)` locators.
    merges: Vec<(usize, usize, usize, usize)>,
}

/// Resolve a `grid` bound to a matrix cell (`grid.coord`) to its rectangle.
///
/// Mirrors `Matrix#dataToLayout`: the locator range expands merged body cells.
pub fn grid_rect(layout: &MatrixLayout, grid: &Grid) -> Option<Rect> {
    let range = layout.locator_range(grid.coord.as_ref(), false)?;
    let (x0, x1, y0, y1) = layout.expand_merges(range)?;
    let (x, width) = layout.span_x(x0, x1)?;
    let (y, height) = layout.span_y(y0, y1)?;
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

impl MatrixLayout {
    fn locator_range(&self, coord: Option<&Value>, clamp: bool) -> Option<(i64, i64, i64, i64)> {
        let default = Value::Array(vec![Value::from(0), Value::from(0)]);
        let coord = coord.unwrap_or(&default);
        let parts = coord.as_array()?;
        let (x0, x1) = self.range_on(true, parts.first(), clamp)?;
        let (y0, y1) = self.range_on(false, parts.get(1), clamp)?;
        Some((x0, x1, y0, y1))
    }

    /// `Matrix#expandRangeByCellMerge`: grow a locator range to cover every
    /// merged cell it intersects.
    fn expand_merges(&self, mut range: (i64, i64, i64, i64)) -> Option<(i64, i64, i64, i64)> {
        loop {
            let (x0, x1, y0, y1) = range;
            let mut expanded = range;
            for &(mx0, my0, mx1, my1) in &self.merges {
                let (mx0, my0, mx1, my1) = (mx0 as i64, my0 as i64, mx1 as i64, my1 as i64);
                let intersects = mx0 <= x1 && mx1 >= x0 && my0 <= y1 && my1 >= y0;
                if intersects {
                    expanded.0 = expanded.0.min(mx0);
                    expanded.1 = expanded.1.max(mx1);
                    expanded.2 = expanded.2.min(my0);
                    expanded.3 = expanded.3.max(my1);
                }
            }
            if expanded == range {
                return Some(range);
            }
            range = expanded;
        }
    }

    fn range_on(&self, is_x: bool, value: Option<&Value>, clamp: bool) -> Option<(i64, i64)> {
        let (values, leaves, levels) = if is_x {
            (
                &self.x_values,
                self.x_leaves.len() as i64,
                self.y_levels.len() as i64,
            )
        } else {
            (
                &self.y_values,
                self.y_leaves.len() as i64,
                self.x_levels.len() as i64,
            )
        };
        match value {
            // `MatrixClampOption`: with `coordClamp`, a `null` entry covers the
            // whole column/row; without it the locator is invalid.
            None | Some(Value::Null) if clamp => Some((0, (leaves - 1).max(0))),
            None | Some(Value::Null) => None,
            Some(Value::Array(range)) if range.len() == 2 => {
                let start = locator(values, leaves, levels, &range[0])?;
                let end = locator(values, leaves, levels, &range[1])?;
                Some((start.min(end), start.max(end)))
            }
            Some(single) => {
                let locator = locator(values, leaves, levels, single)?;
                Some((locator, locator))
            }
        }
    }

    fn span_x(&self, start: i64, end: i64) -> Option<(f64, f64)> {
        self.span(true, start, end)
    }

    fn span_y(&self, start: i64, end: i64) -> Option<(f64, f64)> {
        self.span(false, start, end)
    }

    fn span(&self, is_x: bool, start: i64, end: i64) -> Option<(f64, f64)> {
        let first = self.unit(is_x, start)?;
        let last = self.unit(is_x, end)?;
        Some((first.0, last.0 + last.1 - first.0))
    }

    /// `(offset, size)` of a locator: non-negative locators index leaves,
    /// negative ones index the perpendicular dimension's header levels
    /// (`MatrixDim#getUnitLayoutInfo`).
    fn unit(&self, is_x: bool, locator: i64) -> Option<(f64, f64)> {
        if locator >= 0 {
            let leaves = if is_x { &self.x_leaves } else { &self.y_leaves };
            leaves.get(locator as usize).copied()
        } else {
            let levels = if is_x { &self.y_levels } else { &self.x_levels };
            levels
                .get((locator + levels.len() as i64) as usize)
                .copied()
        }
    }
}

fn locator(values: &[String], leaves: i64, levels: i64, value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => values
            .iter()
            .position(|candidate| candidate == text)
            .map(|index| index as i64),
        Value::Number(number) => {
            let locator = number
                .as_i64()
                .or_else(|| number.as_f64().map(|value| value.round() as i64))?;
            if (locator >= 0 && locator < leaves) || (locator < 0 && locator >= -levels) {
                Some(locator)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Resolve the matrix rectangle from its box layout options
/// (`getLayoutRect` with the `MatrixModel` 10% defaults).
fn matrix_rect(matrix: &Matrix, viewport: Viewport) -> Rect {
    let width = viewport.width;
    let height = viewport.height;
    let width_spec = matrix.width.map(|length| length.resolve(width));
    let height_spec = matrix.height.map(|length| length.resolve(height));
    let default = Position::Percent(10.0);
    let left = match matrix.left {
        Some(Position::Center) => (width - width_spec.unwrap_or(width)).max(0.0) / 2.0,
        Some(position) => position.resolve(width),
        None => match (matrix.right, width_spec) {
            (Some(right), Some(width_spec)) => (width - right.resolve(width) - width_spec).max(0.0),
            _ => default.resolve(width),
        },
    };
    let right = match matrix.right {
        Some(Position::Center) => (width - width_spec.unwrap_or(width)).max(0.0) / 2.0,
        Some(position) => position.resolve(width),
        None => match (matrix.left, width_spec) {
            (Some(_), Some(width_spec)) => (width - left - width_spec).max(0.0),
            _ => default.resolve(width),
        },
    };
    let top = match matrix.top {
        Some(Position::Center) => (height - height_spec.unwrap_or(height)).max(0.0) / 2.0,
        Some(position) => position.resolve(height),
        None => match (matrix.bottom, height_spec) {
            (Some(bottom), Some(height_spec)) => {
                (height - bottom.resolve(height) - height_spec).max(0.0)
            }
            _ => default.resolve(height),
        },
    };
    let bottom = match matrix.bottom {
        Some(Position::Center) => (height - height_spec.unwrap_or(height)).max(0.0) / 2.0,
        Some(position) => position.resolve(height),
        None => match (matrix.top, height_spec) {
            (Some(_), Some(height_spec)) => (height - top - height_spec).max(0.0),
            _ => default.resolve(height),
        },
    };
    let width = width_spec
        .unwrap_or((width - left - right).max(1.0))
        .max(1.0);
    let height = height_spec
        .unwrap_or((height - top - bottom).max(1.0))
        .max(1.0);
    Rect {
        x: left,
        y: top,
        width,
        height,
    }
}

struct DimensionView {
    values: Vec<String>,
    /// Per-leaf `size` option, already resolved to pixels.
    sizes: Vec<Option<f64>>,
    labels: Vec<Option<MatrixLabel>>,
}

fn dimension_view(dimension: Option<&MatrixDimension>, total: f64) -> DimensionView {
    let mut values = Vec::new();
    let mut sizes = Vec::new();
    let mut labels = Vec::new();
    if let Some(dimension) = dimension {
        for cell in &dimension.data {
            let object = cell.object().unwrap_or_default();
            values.push(object.value.clone().unwrap_or_default());
            sizes.push(object.size.map(|size| clamp(size, total)));
            labels.push(object.label.clone());
        }
    }
    DimensionView {
        values,
        sizes,
        labels,
    }
}

fn clamp(size: Length, total: f64) -> f64 {
    size.resolve(total).clamp(0.0, total.max(0.0))
}

fn level_size(dimension: Option<&MatrixDimension>, level: usize, total: f64) -> Option<f64> {
    let dimension = dimension?;
    let configured = dimension
        .levels
        .as_ref()
        .and_then(|levels| levels.get(level))
        .and_then(|level| level.as_ref())
        .and_then(|level| level.level_size)
        .or(dimension.level_size)?;
    Some(clamp(configured, total))
}

fn shows(dimension: Option<&MatrixDimension>) -> bool {
    dimension
        .and_then(|dimension| dimension.show)
        .unwrap_or(true)
}

/// Lay out one `matrix` component.
pub fn layout(matrix: &Matrix, viewport: Viewport) -> MatrixLayout {
    let rect = matrix_rect(matrix, viewport);
    let x = dimension_view(matrix.x.as_ref(), rect.width);
    let y = dimension_view(matrix.y.as_ref(), rect.height);
    let x_shown = shows(matrix.x.as_ref());
    let y_shown = shows(matrix.y.as_ref());
    // A flat dimension has exactly one header level; a hidden dimension's
    // header strip collapses to zero (`layOutUnitsOnDimension`).
    let x_level_count = usize::from(!x.values.is_empty());
    let y_level_count = usize::from(!y.values.is_empty());

    // Along x: the y dimension's header levels come first, then x leaves.
    let mut y_level_sizes = Vec::with_capacity(y_level_count);
    for level in 0..y_level_count {
        y_level_sizes.push(if y_shown {
            level_size(matrix.y.as_ref(), level, rect.width)
        } else {
            Some(0.0)
        });
    }
    let (y_levels, x_leaves) = split_units(
        lay_out_units(rect.x, rect.width, y_level_sizes, x.sizes.clone()),
        y_level_count,
    );
    let mut x_level_sizes = Vec::with_capacity(x_level_count);
    for level in 0..x_level_count {
        x_level_sizes.push(if x_shown {
            level_size(matrix.x.as_ref(), level, rect.height)
        } else {
            Some(0.0)
        });
    }
    let (x_levels, y_leaves) = split_units(
        lay_out_units(rect.y, rect.height, x_level_sizes, y.sizes.clone()),
        x_level_count,
    );

    let header_width = y_levels
        .last()
        .map_or(0.0, |(offset, size)| offset + size - rect.x);
    let header_height = x_levels
        .last()
        .map_or(0.0, |(offset, size)| offset + size - rect.y);

    let mut layout = MatrixLayout {
        rect,
        x_leaves: x_leaves.clone(),
        y_leaves: y_leaves.clone(),
        y_levels,
        x_levels,
        x_values: x.values.clone(),
        y_values: y.values.clone(),
        cells: Vec::new(),
        merges: Vec::new(),
    };

    // Body cells (z2 25): every unit, merged ranges collapsed to the owner.
    let x_count = x_leaves.len();
    let y_count = y_leaves.len();
    let mut covered = vec![vec![false; x_count]; y_count];
    let mut owner = vec![vec![false; x_count]; y_count];
    let mut explicit: Vec<Vec<Option<&MatrixBodyCell>>> = vec![vec![None; x_count]; y_count];
    let mut merges: Vec<(usize, usize, usize, usize)> = Vec::new();
    if let Some(body) = matrix.body.as_ref() {
        for cell in &body.data {
            let Some(range) =
                layout.locator_range(cell.coord.as_ref(), cell.coord_clamp.unwrap_or(false))
            else {
                continue;
            };
            let Some((x0, x1, y0, y1)) = layout.expand_merges(range) else {
                continue;
            };
            if x0 < 0 || y0 < 0 || x_count == 0 || y_count == 0 {
                continue;
            }
            let x0 = (x0 as usize).min(x_count - 1);
            let y0 = (y0 as usize).min(y_count - 1);
            let x1 = (x1 as usize).min(x_count - 1).max(x0);
            let y1 = (y1 as usize).min(y_count - 1).max(y0);
            if cell.merge_cells.unwrap_or(false) && (x0 != x1 || y0 != y1) {
                merges.push((x0, y0, x1, y1));
                explicit[y0][x0] = Some(cell);
                owner[y0][x0] = true;
                for row in covered.iter_mut().take(y1 + 1).skip(y0) {
                    for covered in row.iter_mut().take(x1 + 1).skip(x0) {
                        *covered = true;
                    }
                }
                covered[y0][x0] = false;
            } else {
                for row in explicit.iter_mut().take(y1 + 1).skip(y0) {
                    for slot in row.iter_mut().take(x1 + 1).skip(x0) {
                        *slot = Some(cell);
                    }
                }
            }
        }
    }
    for &(x0, y0, x1, y1) in &merges {
        let (x, width) = layout.span_x(x0 as i64, x1 as i64).unwrap_or((0.0, 0.0));
        let (y, height) = layout.span_y(y0 as i64, y1 as i64).unwrap_or((0.0, 0.0));
        let cell = explicit[y0][x0];
        layout.cells.push(Cell {
            kind: CellKind::Body,
            rect: Rect {
                x,
                y,
                width,
                height,
            },
            value: cell.and_then(|cell| cell.value.clone()),
            label: cell.and_then(|cell| cell.label.clone()),
        });
    }
    for (row, (offset, height)) in y_leaves.iter().copied().enumerate() {
        for (column, (x, width)) in x_leaves.iter().copied().enumerate() {
            if covered[row][column] || owner[row][column] {
                continue;
            }
            let cell = explicit[row][column];
            layout.cells.push(Cell {
                kind: CellKind::Body,
                rect: Rect {
                    x,
                    y: offset,
                    width,
                    height,
                },
                value: cell.and_then(|cell| cell.value.clone()),
                label: cell.and_then(|cell| cell.label.clone()),
            });
        }
    }

    // Corner cells (z2 25, no default border): header level grid.
    if let Some(corner) = matrix.corner.as_ref() {
        for cell in &corner.data {
            let Some(range) =
                layout.locator_range(cell.coord.as_ref(), cell.coord_clamp.unwrap_or(false))
            else {
                continue;
            };
            let Some((x0, x1, y0, y1)) = layout.expand_merges(range) else {
                continue;
            };
            if x0 >= 0 || y0 >= 0 {
                continue;
            }
            let Some((x, width)) = layout.span(true, x0, x1) else {
                continue;
            };
            let Some((y, height)) = layout.span(false, y0, y1) else {
                continue;
            };
            layout.cells.push(Cell {
                kind: CellKind::Corner,
                rect: Rect {
                    x,
                    y,
                    width,
                    height,
                },
                value: cell.value.clone(),
                label: cell.label.clone(),
            });
        }
    }

    // Header cells (z2 50): one per leaf, spanning the whole header strip.
    for (index, (offset, width)) in x_leaves.iter().copied().enumerate() {
        layout.cells.push(Cell {
            kind: CellKind::XHeader,
            rect: Rect {
                x: offset,
                y: rect.y,
                width,
                height: header_height,
            },
            value: Some(x.values[index].clone()),
            label: x.labels.get(index).cloned().flatten(),
        });
    }
    for (index, (offset, height)) in y_leaves.iter().copied().enumerate() {
        layout.cells.push(Cell {
            kind: CellKind::YHeader,
            rect: Rect {
                x: rect.x,
                y: offset,
                width: header_width,
                height,
            },
            value: Some(y.values[index].clone()),
            label: y.labels.get(index).cloned().flatten(),
        });
    }
    layout.merges = merges;

    layout
}

/// One layout run: header levels first, then leaves, sharing the remaining
/// space equally (`Matrix.ts#layOutUnitsOnDimension`).
fn lay_out_units(
    start: f64,
    total: f64,
    headers: Vec<Option<f64>>,
    leaves: Vec<Option<f64>>,
) -> Vec<(f64, f64)> {
    let mut sizes = headers;
    sizes.extend(leaves);
    let mut rest = total;
    let mut count = sizes.len() as i64;
    for size in &mut sizes {
        if let Some(value) = *size {
            let value = value.clamp(0.0, rest.max(0.0));
            *size = Some(value);
            rest = (rest - value).max(0.0);
            count -= 1;
        }
    }
    let computed = if count > 0 { rest / count as f64 } else { 0.0 };
    let not_align = count == 0 && rest >= 1.0;
    let last = sizes.len().saturating_sub(1);
    let mut offset = start;
    let mut units = Vec::with_capacity(sizes.len());
    for (index, size) in sizes.iter().enumerate() {
        let mut unit = size.unwrap_or(computed).max(0.0);
        if index == last && !not_align {
            unit = (start + total - offset).max(0.0);
        }
        units.push((offset, unit));
        offset += unit;
    }
    units
}

/// `(offset, size)` pairs for one dimension.
type Units = Vec<(f64, f64)>;

fn split_units(units: Units, header_count: usize) -> (Units, Units) {
    let mut headers = units;
    let leaves = headers.split_off(header_count.min(headers.len()));
    (headers, leaves)
}

/// Paint the matrix component into the scene, in zrender z-order.
pub fn draw(
    scene: &mut ChartScene,
    matrix: &Matrix,
    layout: &MatrixLayout,
    theme: &Theme,
    measurer: &dyn TextMeasurer,
) {
    let rect = layout.rect;

    // Overall background: no visible paint, but zrender still emits the path
    // with a zero-width stroke (`MatrixView.render`).
    push_rect_path(scene, rect, Some(theme.axis_line.clone()), 0.0);

    for cell in &layout.cells {
        if cell.kind == CellKind::Corner {
            // `makeDefaultCellItemStyleOption(true)`: `borderColor: 'none'`.
            continue;
        }
        push_rect_path(scene, cell.rect, Some(theme.border_tint.clone()), 1.0);
    }

    // Header dividers (`MatrixView.render`): horizontal at the first y row,
    // vertical at the first x column.
    let header_x = layout.x_leaves.first().map(|(offset, _)| *offset);
    let header_y = layout.y_leaves.first().map(|(offset, _)| *offset);
    if let (Some(header_y), Some(_)) = (header_y, layout.x_leaves.first())
        && shows(matrix.x.as_ref())
    {
        push_line(
            scene,
            rect.x,
            header_y,
            rect.right(),
            header_y,
            &theme.border,
        );
    }
    if let (Some(header_x), Some(_)) = (header_x, layout.y_leaves.first())
        && shows(matrix.y.as_ref())
    {
        push_line(
            scene,
            header_x,
            rect.y,
            header_x,
            rect.bottom(),
            &theme.border,
        );
    }

    // Outer border, above the cell borders (z2 99).
    push_rect_path(scene, rect, Some(theme.axis_line.clone()), 1.0);

    for cell in &layout.cells {
        let Some(value) = cell.value.as_deref().filter(|value| !value.is_empty()) else {
            continue;
        };
        let section = match cell.kind {
            CellKind::XHeader => matrix.x.as_ref().and_then(|dim| dim.label.as_ref()),
            CellKind::YHeader => matrix.y.as_ref().and_then(|dim| dim.label.as_ref()),
            CellKind::Body => matrix.body.as_ref().and_then(|body| body.label.as_ref()),
            CellKind::Corner => matrix
                .corner
                .as_ref()
                .and_then(|corner| corner.label.as_ref()),
        };
        let label = effective_label(cell.label.as_ref(), section, theme);
        if !label.show {
            continue;
        }
        let (x, y, width, height) = subpixel_rect(cell.rect, 1.0);
        draw_multiline(
            scene,
            x + width / 2.0,
            y + height / 2.0,
            value,
            &label.color,
            label.font_size,
            measurer,
        );
    }
}

struct EffectiveLabel {
    color: String,
    font_size: f64,
    show: bool,
}

fn effective_label(
    cell: Option<&MatrixLabel>,
    section: Option<&MatrixLabel>,
    theme: &Theme,
) -> EffectiveLabel {
    let show = cell
        .and_then(|label| label.show)
        .or(section.and_then(|label| label.show))
        .unwrap_or(true);
    let color = cell
        .and_then(|label| label.color.clone())
        .or(section.and_then(|label| label.color.clone()))
        .unwrap_or_else(|| theme.text_color_secondary.clone());
    let font_size = cell
        .and_then(|label| label.font_size)
        .or(section.and_then(|label| label.font_size))
        .unwrap_or(theme.font_size as f64);
    EffectiveLabel {
        color,
        font_size,
        show,
    }
}

/// zrender line height is the width of the widest glyph (`getLineHeight` =
/// `stWideCharWidth`); the deterministic metrics fall back to one em for
/// non-ASCII, so a line is one font size tall.
fn draw_multiline(
    scene: &mut ChartScene,
    center_x: f64,
    center_y: f64,
    value: &str,
    color: &str,
    font_size: f64,
    _measurer: &dyn TextMeasurer,
) {
    let lines: Vec<&str> = value.split('\n').collect();
    let line_height = font_size;
    let first = center_y - (lines.len().saturating_sub(1) as f64) * line_height / 2.0;
    for (index, line) in lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        scene.push(SceneCommand::text(
            center_x,
            first + index as f64 * line_height,
            *line,
            color,
            font_size,
            Anchor::Middle,
            TextBaseline::Central,
            0.0,
        ));
    }
}

fn push_rect_path(scene: &mut ChartScene, rect: Rect, stroke: Option<String>, stroke_width: f64) {
    let (x, y, width, height) = subpixel_rect(rect, stroke_width);
    scene.push(SceneCommand::Path {
        d: format!(
            "M{} {}l{} 0l0 {}l{} 0Z",
            num(x),
            num(y),
            num(width),
            num(height),
            num(-width)
        ),
        fill: None,
        fill_opacity: None,
        stroke,
        stroke_width,
        stroke_dash: None,
    });
}

fn push_line(scene: &mut ChartScene, x1: f64, y1: f64, x2: f64, y2: f64, stroke: &str) {
    let (x1, y1, x2, y2) = if (x1 - x2).abs() < f64::EPSILON {
        let x = subpixel(x1, 1.0);
        (x, y1, x, y2)
    } else if (y1 - y2).abs() < f64::EPSILON {
        let y = subpixel(y1, 1.0);
        (x1, y, x2, y)
    } else {
        (x1, y1, x2, y2)
    };
    scene.push(SceneCommand::Path {
        d: format!("M{} {}L{} {}", num(x1), num(y1), num(x2), num(y2)),
        fill: None,
        fill_opacity: None,
        stroke: Some(stroke.to_string()),
        stroke_width: 1.0,
        stroke_dash: None,
    });
}

/// zrender `subPixelOptimize(position, lineWidth, true)`: the centre lands on a
/// half pixel so a 1px border covers exactly one row/column.
fn subpixel(position: f64, line_width: f64) -> f64 {
    if line_width <= 0.0 {
        return position;
    }
    let doubled = (position * 2.0).round();
    if (doubled + line_width.round()) % 2.0 == 0.0 {
        doubled / 2.0
    } else {
        (doubled + 1.0) / 2.0
    }
}

fn subpixel_rect(rect: Rect, line_width: f64) -> (f64, f64, f64, f64) {
    if line_width <= 0.0 {
        return (rect.x, rect.y, rect.width, rect.height);
    }
    let x = subpixel(rect.x, line_width);
    let y = subpixel(rect.y, line_width);
    let right = subpixel(rect.right(), line_width);
    let bottom = subpixel(rect.bottom(), line_width);
    (x, y, right - x, bottom - y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use echan_model::EChartsOption;

    fn option() -> EChartsOption {
        serde_json::from_str(
            r#"{
                "matrix": {
                    "x": { "data": ["Mon", "Tue", "Wed", "Thu", "Fri"], "levelSize": 40 },
                    "y": {
                        "data": [
                            { "value": "8:00\n~\n10:00" },
                            { "value": "10:00\n~\n12:00" },
                            { "value": "12:00\n~\n14:00", "size": 55 },
                            { "value": "14:00\n~\n16:00" },
                            { "value": "16:00\n~\n18:00" },
                            { "value": "18:00\n~\n20:00" }
                        ],
                        "levelSize": 70
                    },
                    "corner": { "data": [{ "coord": [-1, -1], "value": "Time" }] },
                    "body": {
                        "data": [{
                            "coord": [null, 2],
                            "coordClamp": true,
                            "mergeCells": true,
                            "value": "Break"
                        }]
                    },
                    "top": 30,
                    "bottom": 80,
                    "width": "90%",
                    "left": "center"
                },
                "grid": {
                    "id": "0|0",
                    "coordinateSystem": "matrix",
                    "coord": ["Mon", "8:00\n~\n10:00"],
                    "top": 10,
                    "bottom": 10,
                    "left": "center",
                    "width": "90%"
                },
                "series": []
            }"#,
        )
        .expect("matrix option must parse")
    }

    fn full_option() -> EChartsOption {
        let mut option = option();
        option.grid = Some(echan_model::GridOption::One(
            serde_json::from_str(
                r#"{
                    "id": "0|0",
                    "coordinateSystem": "matrix",
                    "coord": ["Mon", "8:00\n~\n10:00"]
                }"#,
            )
            .expect("grid must parse"),
        ));
        option
    }

    #[test]
    fn locus_matches_the_echarts_matrix_reference() {
        // Reference `fixtures/p1/matrix-graph-27.ref.svg`: matrix 40..760 by
        // 30..420, 70px label column, 40px column header, 130px columns, 59px
        // rows except the explicit 55px one.
        let option = option();
        let matrix = option.matrix.as_ref().expect("matrix");
        let layout = layout(matrix, Viewport::new(800.0, 500.0));
        assert_eq!(
            layout.rect,
            Rect {
                x: 40.0,
                y: 30.0,
                width: 720.0,
                height: 390.0,
            }
        );
        assert_eq!(layout.y_levels, vec![(40.0, 70.0)]);
        assert_eq!(layout.x_levels, vec![(30.0, 40.0)]);
        let widths: Vec<f64> = layout.x_leaves.iter().map(|(_, width)| *width).collect();
        assert_eq!(widths, vec![130.0; 5]);
        let heights: Vec<f64> = layout.y_leaves.iter().map(|(_, height)| *height).collect();
        assert_eq!(heights, vec![59.0, 59.0, 55.0, 59.0, 59.0, 59.0]);
    }

    #[test]
    fn merged_cell_collapses_to_one_rect() {
        let option = option();
        let matrix = option.matrix.as_ref().expect("matrix");
        let layout = layout(matrix, Viewport::new(800.0, 500.0));
        let merged: Vec<Rect> = layout
            .cells
            .iter()
            .filter(|cell| cell.value.as_deref() == Some("Break"))
            .map(|cell| cell.rect)
            .collect();
        assert_eq!(
            merged,
            vec![Rect {
                x: 110.0,
                y: 188.0,
                width: 650.0,
                height: 55.0,
            }]
        );
    }

    #[test]
    fn grid_coord_resolves_to_the_cell_rect() {
        // `Matrix#dataToLayout` returns the plain cell rect; a grid then
        // resolves its box options against it (`createBoxLayoutReference`).
        let option = full_option();
        let matrix = option.matrix.as_ref().expect("matrix");
        let layout = layout(matrix, Viewport::new(800.0, 500.0));
        let grid = option.grids().first().expect("grid");
        let cell = grid_rect(&layout, grid).expect("cell rect");
        assert_eq!(
            cell,
            Rect {
                x: 110.0,
                y: 70.0,
                width: 130.0,
                height: 59.0,
            }
        );
        // A cell inside a merged row expands to the merged range
        // (`Matrix#expandRangeByCellMerge`).
        let merged_grid: echan_model::Grid =
            serde_json::from_str(r#"{ "coordinateSystem": "matrix", "coord": ["Mon", 2] }"#)
                .expect("grid must parse");
        assert_eq!(
            grid_rect(&layout, &merged_grid),
            Some(Rect {
                x: 110.0,
                y: 188.0,
                width: 650.0,
                height: 55.0,
            })
        );
        // Without `coordClamp`, a `null` locator is invalid.
        let null_grid: echan_model::Grid =
            serde_json::from_str(r#"{ "coordinateSystem": "matrix", "coord": ["Mon", null] }"#)
                .expect("grid must parse");
        assert_eq!(grid_rect(&layout, &null_grid), None);
    }

    #[test]
    fn header_labels_and_borders_use_the_light_theme() {
        let option = option();
        let matrix = option.matrix.as_ref().expect("matrix");
        let layout = layout(matrix, Viewport::new(800.0, 500.0));
        let theme = Theme::light();
        let mut scene = ChartScene::new(Viewport::new(800.0, 500.0));
        draw(
            &mut scene,
            matrix,
            &layout,
            &theme,
            &crate::painter::BundledTextMeasurer,
        );
        let strokes: Vec<String> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Path {
                    stroke: Some(stroke),
                    stroke_width,
                    ..
                } if *stroke_width > 0.0 => Some(stroke.clone()),
                _ => None,
            })
            .collect();
        assert!(strokes.contains(&theme.border_tint));
        assert!(strokes.contains(&theme.border));
        assert!(strokes.contains(&theme.axis_line));
        let texts: Vec<&str> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                SceneCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Time"));
        assert!(texts.contains(&"Break"));
        assert!(texts.contains(&"Mon"));
        assert!(texts.contains(&"10:00"));
    }
}
