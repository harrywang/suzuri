// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Sunburst geometry: hierarchy values, ring/angle layout, sectors and labels.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 sources:
//!
//! * hierarchy values — `data/Tree.ts` (`completeTreeValue` sums a parent that
//!   has no `value`);
//! * child order — `chart/sunburst/sunburstLayout.ts#sort` (`'desc'` default,
//!   equal values keep ascending `dataIndex`);
//! * ring and angle layout — `chart/sunburst/sunburstLayout.ts` (`rPerLevel`,
//!   `unitRadian`, `startAngle`, `clockwise`, `minAngle`);
//! * colours — `chart/sunburst/sunburstVisual.ts#pickColor` (first-level
//!   palette key, `lift` for deeper rings) and the series `itemStyle`;
//! * sector path — zrender `graphic/helper/roundSector.ts#buildPath`, reused
//!   from [`crate::pie::sector_path`];
//! * labels — `chart/sunburst/SunburstPiece.ts#updateData` (inside contrast
//!   fill, radial/tangential rotation, upside-down flip).
//!
//! Layout is painter-independent and never consults fixture identifiers
//! (ADR-0062 discipline).

use echan_model::{DataItem, EChartsOption, NumericValue, Series, Theme};
use serde_json::Value;

use crate::layout::{apply_formatter, parse_color};
use crate::painter::{TextMeasurer, num};
use crate::pie::{PieGeometry, SectorLayout, sector_path};
use crate::scene::{Anchor, ChartScene, SceneCommand, TextBaseline, Viewport};

const PI: f64 = std::f64::consts::PI;
const TAU: f64 = std::f64::consts::TAU;
const RADIAN: f64 = PI / 180.0;
/// `tokens.color.neutral50`; the virtual root's palette answer.
const NEUTRAL_50: &str = "#86878c";
const DARK_LABEL_COLOR: &str = "#333";
const LIGHT_LABEL_COLOR: &str = "#ccc";
const LIGHTER_LABEL_COLOR: &str = "#eee";
/// `DARK_MODE_THRESHOLD` in zrender's `Path#getInsideTextStroke`.
const DARK_MODE_THRESHOLD: f64 = 0.5;

/// True when at least one series is a sunburst.
pub fn uses_sunburst(option: &EChartsOption) -> bool {
    option
        .series
        .iter()
        .any(|series| series.kind() == "sunburst")
}

/// One data-tree node with its resolved value and pre-order `dataIndex`.
#[derive(Debug, Clone)]
struct Node {
    data_index: usize,
    name: Option<String>,
    raw_value: f64,
    value: f64,
    color: Option<String>,
    depth: usize,
    children: Vec<Node>,
}

impl Node {
    fn height(&self) -> usize {
        1 + self.children.iter().map(Node::height).max().unwrap_or(0)
    }
}

fn named_value(value: &NumericValue) -> f64 {
    match value {
        NumericValue::Number(number) => *number,
        NumericValue::Array(values) => values.first().copied().unwrap_or(f64::NAN),
    }
}

fn build_node(named: &echan_model::NamedData, depth: usize, next_index: &mut usize) -> Node {
    let data_index = *next_index;
    *next_index += 1;
    Node {
        data_index,
        name: named.name.clone(),
        raw_value: named_value(&named.value),
        value: f64::NAN,
        color: named
            .item_style
            .as_ref()
            .and_then(|style| style.color.clone()),
        depth,
        children: build_children(&named.children, depth + 1, next_index),
    }
}

fn build_children(
    items: &[Box<echan_model::NamedData>],
    depth: usize,
    next_index: &mut usize,
) -> Vec<Node> {
    items
        .iter()
        .map(|named| build_node(named, depth, next_index))
        .collect()
}

fn build_top(items: &[Option<DataItem>], next_index: &mut usize) -> Vec<Node> {
    let mut nodes = Vec::new();
    for item in items.iter().flatten() {
        let DataItem::Object(named) = item else {
            continue;
        };
        nodes.push(build_node(named, 1, next_index));
    }
    nodes
}

/// `data/Tree.ts#completeTreeValue`: a parent without its own value sums its
/// children.
fn complete_value(node: &mut Node) {
    for child in &mut node.children {
        complete_value(child);
    }
    if node.raw_value.is_nan() {
        node.value = node
            .children
            .iter()
            .map(|child| child.value)
            .fold(0.0, |sum, value| sum + value);
    } else {
        node.value = node.raw_value;
    }
}

/// `chart/sunburst/sunburstLayout.ts#sort`: descending/ascending value, ties by
/// `dataIndex` (ascending for `'desc'`, descending for `'asc'`).
fn sort_children(nodes: &mut [Node], order: Option<&str>) {
    let Some(order) = order else {
        for node in nodes {
            sort_children(&mut node.children, None);
        }
        return;
    };
    let ascending = order == "asc";
    nodes.sort_by(|a, b| {
        let diff = (a.value - b.value) * if ascending { 1.0 } else { -1.0 };
        if diff != 0.0 {
            // `f64::total_cmp` keeps NaN deterministic; ECharts' `NaN - NaN`
            // is falsy and falls through to the dataIndex tie-break.
            diff.total_cmp(&0.0)
        } else {
            let tie = (a.data_index as i64 - b.data_index as i64) * if ascending { -1 } else { 1 };
            tie.cmp(&0)
        }
    });
    for node in nodes {
        sort_children(&mut node.children, Some(order));
    }
}

/// `zrender/src/tool/color.ts#lift`: blend each channel toward white.
fn lift(color: &str, level: f64) -> String {
    let Some((red, green, blue, alpha)) = parse_color(color) else {
        return color.to_string();
    };
    let channel = |value: f64| -> i64 {
        let lifted = ((255.0 - value) * level + value) as i64;
        lifted.clamp(0, 255)
    };
    if alpha < 1.0 {
        format!(
            "rgba({},{},{},{})",
            channel(red),
            channel(green),
            channel(blue),
            alpha
        )
    } else {
        format!("rgb({},{},{})", channel(red), channel(green), channel(blue))
    }
}

/// zrender `tool/color.ts#lum` (0..1, blended over white).
fn luminance(color: &str) -> f64 {
    match parse_color(color) {
        Some((red, green, blue, alpha)) => {
            (0.299 * red + 0.587 * green + 0.114 * blue) * alpha / 255.0 + (1.0 - alpha)
        }
        None => 0.0,
    }
}

/// `Path#getInsideTextFill`: contrast colour for text inside a filled sector.
fn inside_text_fill(fill: &str) -> &'static str {
    let value = luminance(fill);
    if value > 0.5 {
        DARK_LABEL_COLOR
    } else if value > 0.2 {
        LIGHTER_LABEL_COLOR
    } else {
        LIGHT_LABEL_COLOR
    }
}

/// First-level ancestor key used by `pickColor`: the name, else `dataIndex`.
fn palette_key(node: &Node) -> String {
    node.name
        .clone()
        .unwrap_or_else(|| node.data_index.to_string())
}

/// Assign palette colours to nodes without an explicit or series fill.
fn assign_palette(
    nodes: &mut [Node],
    palette: &[String],
    series_fill: Option<&str>,
    tree_height: usize,
) {
    if palette.is_empty() {
        return;
    }
    let mut names: Vec<String> = Vec::new();
    let mut next = 0usize;
    assign_palette_nodes(
        nodes,
        palette,
        series_fill,
        tree_height,
        None,
        &mut names,
        &mut next,
    );
}

#[allow(clippy::too_many_arguments)]
fn assign_palette_nodes(
    nodes: &mut [Node],
    palette: &[String],
    series_fill: Option<&str>,
    tree_height: usize,
    inherited_key: Option<&str>,
    names: &mut Vec<String>,
    next: &mut usize,
) {
    for node in nodes {
        // `pickColor` keys the palette by the first-level ancestor's name (or
        // dataIndex); every descendant reuses that colour, lifted per ring.
        let key = inherited_key
            .map(str::to_string)
            .unwrap_or_else(|| palette_key(node));
        if node.color.is_none() {
            if let Some(fill) = series_fill {
                node.color = Some(fill.to_string());
            } else {
                let color = match names.iter().position(|name| *name == key) {
                    Some(index) => palette[index % palette.len()].clone(),
                    None => {
                        names.push(key.clone());
                        let color = palette[*next % palette.len()].clone();
                        *next += 1;
                        color
                    }
                };
                node.color = Some(if node.depth > 1 {
                    let level =
                        (node.depth as f64 - 1.0) / (tree_height as f64 - 1.0).max(1.0) * 0.5;
                    lift(&color, level)
                } else {
                    color
                });
            }
        }
        assign_palette_nodes(
            &mut node.children,
            palette,
            series_fill,
            tree_height,
            Some(&key),
            names,
            next,
        );
    }
}

/// One laid-out sector, ready for [`sector_path`].
struct Sector {
    start: f64,
    end: f64,
    r0: f64,
    r: f64,
    fill: String,
    node_index: usize,
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    node: &Node,
    start_angle: f64,
    dir: f64,
    unit: f64,
    min_angle: f64,
    still_show_zero_sum: bool,
    sum: f64,
    root_depth: usize,
    r0: f64,
    r_per_level: f64,
    sectors: &mut Vec<Sector>,
) -> f64 {
    let mut end_angle = start_angle;
    if node.depth > root_depth {
        let mut angle = if sum == 0.0 && still_show_zero_sum {
            unit
        } else {
            node.value * unit
        };
        if angle < min_angle {
            angle = min_angle;
        }
        end_angle = start_angle + dir * angle;
        let depth = (node.depth - root_depth - 1) as f64;
        sectors.push(Sector {
            start: start_angle,
            end: end_angle,
            r0: r0 + r_per_level * depth,
            r: r0 + r_per_level * (depth + 1.0),
            fill: node.color.clone().unwrap_or_else(|| NEUTRAL_50.to_string()),
            node_index: node.data_index,
        });
    }
    let mut sibling_angle = 0.0;
    for child in &node.children {
        sibling_angle += render_node(
            child,
            start_angle + sibling_angle,
            dir,
            unit,
            min_angle,
            still_show_zero_sum,
            sum,
            root_depth,
            r0,
            r_per_level,
            sectors,
        );
    }
    end_angle - start_angle
}

/// Lay out every sunburst series into `scene`.
pub fn layout_sunburst(
    scene: &mut ChartScene,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    for series in option
        .series
        .iter()
        .filter(|series| series.kind() == "sunburst")
    {
        draw_series(scene, series, option, theme, viewport, measurer);
    }
}

fn draw_series(
    scene: &mut ChartScene,
    series: &Series,
    option: &EChartsOption,
    theme: &Theme,
    viewport: Viewport,
    measurer: &dyn TextMeasurer,
) {
    let mut next_index = 1usize;
    let children = build_top(&series.data, &mut next_index);
    let mut root = Node {
        data_index: 0,
        name: None,
        raw_value: f64::NAN,
        value: f64::NAN,
        color: None,
        depth: 0,
        children,
    };
    complete_value(&mut root);

    let order = match series.sort.as_ref() {
        Some(Value::String(order)) => Some(order.as_str()),
        Some(Value::Null) | None => {
            // The series default is `'desc'`; an explicit `null` disables
            // sorting (`SunburstSeries.defaultOption.sort`).
            if series.sort.is_none() {
                Some("desc")
            } else {
                None
            }
        }
        _ => Some("desc"),
    };
    sort_children(&mut root.children, order);

    let palette: Vec<String> = option
        .color
        .clone()
        .filter(|palette| !palette.is_empty())
        .unwrap_or_else(|| theme.palette.clone());
    let series_fill = series
        .item_style
        .as_ref()
        .and_then(|style| style.color.as_deref());
    let tree_height = root.height();
    assign_palette(&mut root.children, &palette, series_fill, tree_height);

    let size = viewport.width.min(viewport.height);
    let (r0_spec, r_spec) = match &series.radius {
        Some(echan_model::Radius::One(radius)) => (echan_model::Length::Px(0.0), *radius),
        Some(echan_model::Radius::Pair(values)) => (
            values
                .first()
                .copied()
                .unwrap_or(echan_model::Length::Px(0.0)),
            values
                .get(1)
                .copied()
                .unwrap_or(echan_model::Length::Px(0.0)),
        ),
        None => (
            echan_model::Length::Px(0.0),
            echan_model::Length::Percent(75.0),
        ),
    };
    let center = series.center.unwrap_or([
        echan_model::Length::Percent(50.0),
        echan_model::Length::Percent(50.0),
    ]);
    let geometry = PieGeometry {
        cx: center[0].resolve(viewport.width),
        cy: center[1].resolve(viewport.height),
        r0: r0_spec.resolve(size / 2.0),
        r: r_spec.resolve(size / 2.0),
        view_left: 0.0,
        view_top: 0.0,
        view_width: viewport.width,
        view_height: viewport.height,
    };

    let start_angle = -series.start_angle.unwrap_or(90.0) * RADIAN;
    let dir = if series.clockwise.unwrap_or(true) {
        1.0
    } else {
        -1.0
    };
    let min_angle = series.min_angle.unwrap_or(0.0) * RADIAN;
    let still_show_zero_sum = series.still_show_zero_sum.unwrap_or(true);
    let sum = root.value;
    let valid_count = root
        .children
        .iter()
        .filter(|child| !child.value.is_nan())
        .count();
    let denominator = if sum == 0.0 || !sum.is_finite() {
        valid_count as f64
    } else {
        sum
    };
    let unit = if denominator > 0.0 {
        TAU / denominator
    } else {
        0.0
    };
    let levels = tree_height.saturating_sub(1).max(1);
    let r_per_level = (geometry.r - geometry.r0) / levels as f64;

    let mut sectors = Vec::new();
    render_node(
        &root,
        start_angle,
        dir,
        unit,
        min_angle,
        still_show_zero_sum,
        sum,
        0,
        geometry.r0,
        r_per_level,
        &mut sectors,
    );

    let stroke_color = series
        .item_style
        .as_ref()
        .and_then(|style| style.border_color.clone())
        .unwrap_or_else(|| "white".to_string());
    let stroke_width = series
        .item_style
        .as_ref()
        .and_then(|style| style.border_width)
        .unwrap_or(1.0);
    let fill_opacity = series
        .item_style
        .as_ref()
        .and_then(|style| style.opacity)
        .filter(|opacity| *opacity != 1.0);

    // Labels are looked up by `dataIndex`; keep a flat view of the sorted tree
    // so a sector can find its node.
    let mut flat: Vec<&Node> = Vec::new();
    flatten(&root, &mut flat);

    for sector in &sectors {
        let path = sector_path(
            &geometry,
            &SectorLayout {
                index: sector.node_index,
                value: Some(0.0),
                angle: (sector.end - sector.start).abs(),
                start: sector.start,
                end: sector.end,
                r0: sector.r0,
                r: sector.r,
            },
            dir >= 0.0,
            [0.0; 4],
        );
        if path.is_empty() {
            continue;
        }
        scene.push(SceneCommand::PathStroke {
            d: path,
            fill: Some(sector.fill.clone()),
            fill_opacity,
            stroke: (stroke_width > 0.0).then(|| stroke_color.clone()),
            stroke_width,
            stroke_dash: None,
            stroke_opacity: None,
            stroke_linecap: None,
            stroke_linejoin: Some("bevel".to_string()),
        });

        let Some(node) = flat
            .iter()
            .find(|node| node.data_index == sector.node_index)
        else {
            continue;
        };
        draw_label(
            scene,
            node,
            sector,
            series,
            theme,
            geometry.cx,
            geometry.cy,
            measurer,
        );
    }
}

fn flatten<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
    out.push(node);
    for child in &node.children {
        flatten(child, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_label(
    scene: &mut ChartScene,
    node: &Node,
    sector: &Sector,
    series: &Series,
    theme: &Theme,
    cx: f64,
    cy: f64,
    measurer: &dyn TextMeasurer,
) {
    let Some(name) = node.name.as_deref() else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let label = series.label.as_ref();
    if label.and_then(|label| label.show) == Some(false) {
        return;
    }
    let text = match label.and_then(|label| label.formatter.as_deref()) {
        Some(template) => apply_formatter(Some(template), &num(node.value), name, ""),
        None => name.to_string(),
    };
    if text.is_empty() {
        return;
    }
    let mid_angle = (sector.start + sector.end) / 2.0;

    let position = label
        .and_then(|label| label.position.as_deref())
        .unwrap_or("inside");
    let distance = label.and_then(|label| label.distance).unwrap_or(5.0);
    let rotate_type = label.and_then(|label| label.rotate.as_ref());
    let mid_normal = normalize_radian(mid_angle);
    let flip_start = PI * 0.5;
    let flip_end = PI * 1.5;
    let needs_flip = mid_normal > flip_start && mid_normal < flip_end;
    let radius = if position == "outside" {
        sector.r + distance
    } else {
        (sector.r + sector.r0) / 2.0
    };
    let x = cx + radius * mid_angle.cos();
    let y = cy + radius * mid_angle.sin();
    let rotate = match rotate_type {
        Some(Value::String(kind)) if kind == "tangential" => {
            normalize_radian(PI / 2.0 - mid_angle) + if needs_flip { PI } else { 0.0 }
        }
        Some(Value::String(kind)) if kind == "none" => 0.0,
        Some(Value::Number(degrees)) => degrees.as_f64().unwrap_or(0.0) * RADIAN,
        // `radial` is the default.
        _ => normalize_radian(-mid_angle) + if needs_flip { PI } else { 0.0 },
    };
    let fill = label
        .and_then(|label| label.color.clone())
        .unwrap_or_else(|| inside_text_fill(&sector.fill).to_string());
    let font_size = label
        .and_then(|label| label.font_size)
        .unwrap_or(theme.font_size as f64);
    let stroke = if fill == DARK_LABEL_COLOR {
        None
    } else if luminance(&fill) < DARK_MODE_THRESHOLD {
        Some(sector.fill.clone())
    } else {
        None
    };
    let _ = measurer;
    scene.push(SceneCommand::Text {
        x,
        y,
        text,
        fill,
        fill_opacity: None,
        stroke,
        stroke_width: 2.0,
        stroke_opacity: None,
        font_size,
        font_weight: None,
        anchor: Anchor::Middle,
        baseline: TextBaseline::Central,
        // zrender's `rotation` is counter-clockwise; the SVG writer emits
        // clockwise degrees, so negate the stored value.
        rotate: -rotate / RADIAN,
    });
}

fn normalize_radian(radian: f64) -> f64 {
    let mut value = radian % TAU;
    if value < 0.0 {
        value += TAU;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::painter::BundledTextMeasurer;

    fn option(json: &str) -> EChartsOption {
        serde_json::from_str(json).expect("option must parse")
    }

    #[test]
    fn parent_without_value_sums_children() {
        let series: Series = serde_json::from_str(
            r#"{"type":"sunburst","data":[{"name":"a","children":[
                {"name":"a1","value":3},{"name":"a2","value":5}]}]}"#,
        )
        .expect("series must parse");
        let mut next = 1;
        let mut children = build_top(&series.data, &mut next);
        let mut root = Node {
            data_index: 0,
            name: None,
            raw_value: f64::NAN,
            value: f64::NAN,
            color: None,
            depth: 0,
            children: std::mem::take(&mut children),
        };
        complete_value(&mut root);
        assert_eq!(root.value, 8.0);
        assert_eq!(root.children[0].value, 8.0);
    }

    #[test]
    fn sort_desc_orders_children_by_value() {
        let series: Series = serde_json::from_str(
            r#"{"type":"sunburst","sort":"desc","data":[
                {"name":"small","value":2},{"name":"big","value":9}]}"#,
        )
        .expect("series must parse");
        let mut next = 1;
        let mut nodes = build_top(&series.data, &mut next);
        for node in &mut nodes {
            complete_value(node);
        }
        sort_children(&mut nodes, Some("desc"));
        assert_eq!(nodes[0].name.as_deref(), Some("big"));
        assert_eq!(nodes[1].name.as_deref(), Some("small"));
    }

    #[test]
    fn layout_emits_one_sector_per_visible_node() {
        let option = option(
            r#"{"series":{"type":"sunburst","radius":["0%","80%"],
                "data":[{"name":"a","value":3},{"name":"b","value":1}]}}"#,
        );
        let viewport = Viewport::new(400.0, 300.0);
        let mut scene = ChartScene::new(viewport);
        layout_sunburst(
            &mut scene,
            &option,
            &Theme::light(),
            viewport,
            &BundledTextMeasurer,
        );
        let paths = scene
            .commands
            .iter()
            .filter(|command| matches!(command, SceneCommand::PathStroke { .. }))
            .count();
        assert_eq!(paths, 2);
    }
}
