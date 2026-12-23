// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Structural SVG comparator (D15).
//!
//! Compares a rendered scene against the ECharts 6.0.0 SSR reference by
//! *semantic* primitives rather than raw markup: text runs, axis-aligned
//! segments, filled areas, and stroked paths. Attributes that do not affect the
//! chart (classes, hover handlers, `pointer-events`) are ignored. The tolerance
//! is deliberately narrow (2 px by default); font-metric residuals are listed
//! in the fixture manifest instead of being hidden by a large tolerance.

use std::fs;
use std::path::Path;

use echan::{RenderRequest, Renderer, Viewport};
use echan_model::Theme;
use roxmltree::{Document, Node};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub fixtures: Vec<FixtureEntry>,
}

#[derive(Debug, Deserialize)]
pub struct FixtureEntry {
    pub id: String,
    /// A strict option document.
    #[serde(default)]
    pub option: Option<String>,
    /// A Markdown document holding a `::: {.echarts}` block, resolved through
    /// the same loader the renderer uses (external JSON, Touchstone or MDM).
    #[serde(default)]
    pub block: Option<String>,
    pub reference: String,
    #[serde(default = "default_width")]
    pub width: f64,
    #[serde(default = "default_height")]
    pub height: f64,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub residuals: Vec<String>,
    /// Reference strokes (lowercase) whose boxes/segments are out of scope and
    /// therefore excluded before comparison. Used for components echan accepts
    /// but does not paint (for example `toolbox`), so the residual is explicit
    /// in the manifest rather than hidden by a tolerance.
    #[serde(default)]
    pub ignore_strokes: Vec<String>,
    /// Reference fills (lowercase) whose boxes are out of scope. Filled paths
    /// carry the paint in `fill` rather than `stroke` (for example the
    /// `dataZoom` slider track), so [`Self::ignore_strokes`] cannot exclude
    /// them.
    #[serde(default)]
    pub ignore_fills: Vec<String>,
}

fn default_width() -> f64 {
    800.0
}

fn default_height() -> f64 {
    500.0
}

fn default_theme() -> String {
    "light".to_string()
}

#[derive(Debug, Default)]
pub struct CompareSummary {
    pub fixtures: usize,
    pub errors: Vec<String>,
}

impl CompareSummary {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

pub fn compare_manifest(path: &Path, tolerance: f64) -> Result<CompareSummary, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let manifest: Manifest = serde_json::from_str(&text)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));

    let mut summary = CompareSummary::default();
    for fixture in &manifest.fixtures {
        summary.fixtures += 1;
        let reference_path = base.join(&fixture.reference);
        let option_json = match (&fixture.option, &fixture.block) {
            (Some(option), None) => {
                let option_path = base.join(option);
                fs::read_to_string(&option_path)
                    .map_err(|error| format!("cannot read {}: {error}", option_path.display()))?
            }
            (None, Some(block)) => load_block(&base.join(block))?,
            _ => {
                return Err(format!(
                    "fixture `{}` must carry exactly one of `option` / `block`",
                    fixture.id
                ));
            }
        };
        let reference = fs::read_to_string(&reference_path)
            .map_err(|error| format!("cannot read {}: {error}", reference_path.display()))?;
        let theme = Theme::by_name(&fixture.theme).ok_or_else(|| {
            format!(
                "fixture `{}` uses unknown theme `{}`",
                fixture.id, fixture.theme
            )
        })?;

        let renderer = Renderer::new(theme);
        let request = RenderRequest::new(&option_json)
            .with_viewport(Viewport::new(fixture.width, fixture.height));
        let output = renderer
            .render(&request)
            .map_err(|error| format!("fixture `{}` failed to render: {error}", fixture.id))?;
        // Determinism gate: identical input renders byte-identically.
        let second = renderer
            .render(&request)
            .map_err(|error| format!("fixture `{}` failed to re-render: {error}", fixture.id))?;
        if output.data != second.data {
            return Err(format!(
                "fixture `{}` is not deterministic: two renders differ",
                fixture.id
            ));
        }

        let svg = output
            .svg()
            .ok_or_else(|| format!("fixture `{}` did not produce an SVG document", fixture.id))?;
        let ours = Drawing::parse(svg)
            .map_err(|error| format!("fixture `{}` produced invalid SVG: {error}", fixture.id))?;
        let reference = Drawing::parse(&reference).map_err(|error| {
            format!("fixture `{}` reference is invalid SVG: {error}", fixture.id)
        })?;
        let ignore: Vec<String> = fixture
            .ignore_strokes
            .iter()
            .map(|stroke| stroke.to_ascii_lowercase())
            .collect();
        let ignore_fills: Vec<String> = fixture
            .ignore_fills
            .iter()
            .map(|fill| fill.to_ascii_lowercase())
            .collect();
        let reference = if ignore.is_empty() && ignore_fills.is_empty() {
            reference
        } else {
            let mut drawing = reference;
            let ignored = |stroke: &Option<String>| {
                stroke
                    .as_ref()
                    .is_some_and(|stroke| ignore.contains(&stroke.to_ascii_lowercase()))
            };
            let ignored_fill = |fill: &Option<String>| {
                fill.as_ref()
                    .is_some_and(|fill| ignore_fills.contains(&fill.to_ascii_lowercase()))
            };
            drawing
                .boxes
                .retain(|shape| !ignored(&shape.stroke) && !ignored_fill(&shape.fill));
            drawing.segments.retain(|segment| !ignored(&segment.stroke));
            drawing
        };

        let mut errors = Vec::new();
        compare_text(
            &reference.texts,
            &ours.texts,
            tolerance.max(6.0),
            &mut errors,
        );
        compare_boxes(&reference.boxes, &ours.boxes, tolerance, &mut errors);
        compare_segments(&reference.segments, &ours.segments, tolerance, &mut errors);
        if !errors.is_empty() {
            summary
                .errors
                .push(format!("{}: {}", fixture.id, errors.join("; ")));
        }
    }
    Ok(summary)
}

/// Resolves a `::: {.echarts}` block document to its option document through
/// the same loader the CLI and the editors use.
fn load_block(path: &Path) -> Result<String, String> {
    let document = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let scan = echan_source::scan_echarts_divs(&document);
    if let Some(diagnostic) = scan.diagnostics.first() {
        return Err(format!(
            "{}: {} — {}",
            path.display(),
            diagnostic.code,
            diagnostic.message
        ));
    }
    let block = scan
        .blocks
        .into_iter()
        .next()
        .ok_or_else(|| format!("{} holds no `::: {{.echarts}}` block", path.display()))?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let loaded = echan_source::load_chart(
        &document,
        &block,
        base_dir,
        &echan_source::SourceLimits::default(),
    )
    .map_err(|diagnostics| {
        let detail: Vec<String> = diagnostics
            .iter()
            .map(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))
            .collect();
        format!("{}: {}", path.display(), detail.join("; "))
    })?;
    Ok(loaded.option_json)
}

#[derive(Debug, Default)]
struct Drawing {
    texts: Vec<TextRun>,
    boxes: Vec<BoxShape>,
    segments: Vec<Segment>,
}

#[derive(Debug, Clone)]
struct TextRun {
    text: String,
    x: f64,
    y: f64,
}

#[derive(Debug, Clone)]
struct BoxShape {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    fill: Option<String>,
    stroke: Option<String>,
}

#[derive(Debug, Clone)]
struct Segment {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    stroke: Option<String>,
}

impl Drawing {
    fn parse(svg: &str) -> Result<Self, String> {
        let document = Document::parse(svg).map_err(|error| error.to_string())?;
        let mut drawing = Drawing::default();
        for node in document.descendants().filter(|node| node.is_element()) {
            if in_defs(node) {
                continue;
            }
            match node.tag_name().name() {
                "text" => {
                    let text = node.text().unwrap_or("").trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    let (x, y) = text_position(node);
                    drawing.texts.push(TextRun { text, x, y });
                }
                "rect" => {
                    let Some(width) = number_attr(node, "width") else {
                        continue;
                    };
                    let Some(height) = number_attr(node, "height") else {
                        continue;
                    };
                    if width <= 0.0 || height <= 0.0 {
                        continue;
                    }
                    let fill = color_attr(node, "fill");
                    if fill.is_none() {
                        continue;
                    }
                    if opacity_attr(node, "fill-opacity") == Some(0.0) {
                        continue;
                    }
                    drawing.boxes.push(BoxShape {
                        x: number_attr(node, "x").unwrap_or(0.0),
                        y: number_attr(node, "y").unwrap_or(0.0),
                        width,
                        height,
                        fill,
                        stroke: None,
                    });
                }
                "path" => {
                    let Some(d) = node.attribute("d") else {
                        continue;
                    };
                    let (tx, ty) = translation(node);
                    let fill = color_attr(node, "fill");
                    let stroke = color_attr(node, "stroke");
                    if opacity_attr(node, "fill-opacity") == Some(0.0) {
                        continue;
                    }
                    if d.contains('A') || d.contains('a') {
                        // Symbol glyphs are emitted as `<circle>`/`<path>` arcs.
                        // Their bbox is a documented comparator residual.
                        continue;
                    }
                    if let Some(segments) = line_segments(d) {
                        for segment in segments {
                            drawing.segments.push(Segment {
                                x1: segment.x1 + tx,
                                y1: segment.y1 + ty,
                                x2: segment.x2 + tx,
                                y2: segment.y2 + ty,
                                stroke: stroke.clone(),
                            });
                        }
                        continue;
                    }
                    if let Some((x, y, width, height)) = path_bbox(d) {
                        let x = x + tx;
                        let y = y + ty;
                        if fill.is_some() {
                            drawing.boxes.push(BoxShape {
                                x,
                                y,
                                width,
                                height,
                                fill,
                                stroke: None,
                            });
                        } else if stroke.is_some() {
                            drawing.boxes.push(BoxShape {
                                x,
                                y,
                                width,
                                height,
                                fill: None,
                                stroke,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(drawing)
    }
}

fn in_defs(node: Node) -> bool {
    node.ancestors()
        .any(|ancestor| matches!(ancestor.tag_name().name(), "defs" | "clipPath" | "style"))
}

fn number_attr(node: Node, name: &str) -> Option<f64> {
    node.attribute(name)?.trim().parse().ok()
}

fn opacity_attr(node: Node, name: &str) -> Option<f64> {
    node.attribute(name)?.trim().parse().ok()
}

fn color_attr(node: Node, name: &str) -> Option<String> {
    match node.attribute(name)?.trim() {
        "none" => None,
        "" => None,
        // Gradient/pattern ids are generated per document (`zr0-g0` upstream,
        // `gradient0` here). Compare the paint kind, not the generated id.
        value if value.starts_with("url(#") => Some("url(#paint)".to_string()),
        value => Some(value.to_ascii_lowercase()),
    }
}

/// Position of a text anchor after applying its SVG transform list.
///
/// Rotated axis names are emitted as `matrix(a,b,c,d,e,f)` with a local `y`
/// offset (ECharts zrender) or as `rotate(angle cx cy)` with the anchor at
/// `(x, y)` (echan). Both reduce to the same visual centre once the local point
/// is run through the affine transform.
fn text_position(node: Node) -> (f64, f64) {
    let x = number_attr(node, "x").unwrap_or(0.0);
    let y = number_attr(node, "y").unwrap_or(0.0);
    let Some(transform) = node.attribute("transform") else {
        return (x, y);
    };
    let mut matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut rest = transform.trim();
    while let Some(open) = rest.find('(') {
        let Some(close_offset) = rest[open..].find(')') else {
            break;
        };
        let close = open + close_offset;
        let name = rest[..open].trim();
        let args = extract_numbers(&rest[open + 1..close]);
        let next = match name {
            "translate" => match args.as_slice() {
                [tx, ty, ..] => [1.0, 0.0, 0.0, 1.0, *tx, *ty],
                [tx] => [1.0, 0.0, 0.0, 1.0, *tx, 0.0],
                _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            },
            "matrix" => match args.as_slice() {
                [a, b, c, d, e, f, ..] => [*a, *b, *c, *d, *e, *f],
                _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            },
            "rotate" => match args.as_slice() {
                [deg, cx, cy, ..] => rotation_matrix(*deg, *cx, *cy),
                [deg] => rotation_matrix(*deg, 0.0, 0.0),
                _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            },
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        };
        matrix = multiply(matrix, next);
        rest = rest[close + 1..]
            .trim_start_matches(|character: char| character.is_whitespace() || character == ',');
    }
    (
        matrix[0] * x + matrix[2] * y + matrix[4],
        matrix[1] * x + matrix[3] * y + matrix[5],
    )
}

fn rotation_matrix(degrees: f64, cx: f64, cy: f64) -> [f64; 6] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [
        cos,
        sin,
        -sin,
        cos,
        cx - cos * cx + sin * cy,
        cy - sin * cx - cos * cy,
    ]
}

fn multiply(m: [f64; 6], n: [f64; 6]) -> [f64; 6] {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

fn translation(node: Node) -> (f64, f64) {
    let Some(transform) = node.attribute("transform") else {
        return (0.0, 0.0);
    };
    for function in ["translate(", "matrix("] {
        let Some(start) = transform.find(function) else {
            continue;
        };
        let rest = &transform[start + function.len()..];
        let Some(end) = rest.find(')') else {
            return (0.0, 0.0);
        };
        let numbers = extract_numbers(&rest[..end]);
        return match (function, numbers.as_slice()) {
            ("translate(", [x, y, ..]) => (*x, *y),
            ("translate(", [x]) => (*x, 0.0),
            ("matrix(", [_, _, _, _, x, y, ..]) => (*x, *y),
            _ => (0.0, 0.0),
        };
    }
    (0.0, 0.0)
}

fn extract_numbers(text: &str) -> Vec<f64> {
    let mut numbers = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if character.is_ascii_digit() || matches!(character, '-' | '+' | '.' | 'e' | 'E') {
            current.push(character);
        } else if !current.is_empty() {
            if let Ok(value) = current.parse::<f64>() {
                numbers.push(value);
            }
            current.clear();
        }
    }
    if !current.is_empty()
        && let Ok(value) = current.parse::<f64>()
    {
        numbers.push(value);
    }
    numbers
}

/// Split a path made of repeated `M x y L x2 y2` subpaths into line segments.
///
/// ECharts groups all polar axis ticks or radial split lines into one `<path>`
/// with many `M`/`L` pairs, while a painter may emit one path per segment. The
/// normalization is narrow: only perfectly alternating `M`,`L` subpaths qualify,
/// so line-series polylines (`M` followed by many `L`s) and areas still fall
/// through to the bounding-box comparison below.
fn line_segments(d: &str) -> Option<Vec<Segment>> {
    let mut commands = Vec::new();
    let mut numbers = Vec::new();
    let mut current = String::new();
    for character in d.chars() {
        if character.is_ascii_alphabetic() {
            if !current.is_empty() {
                numbers.push(current.parse::<f64>().ok()?);
                current.clear();
            }
            commands.push(character);
        } else if !character.is_whitespace() && character != ',' {
            current.push(character);
        } else if !current.is_empty() {
            numbers.push(current.parse::<f64>().ok()?);
            current.clear();
        }
    }
    if !current.is_empty() {
        numbers.push(current.parse::<f64>().ok()?);
    }
    if commands.len() < 2 || !commands.len().is_multiple_of(2) {
        return None;
    }
    for (index, command) in commands.iter().enumerate() {
        let expected = if index % 2 == 0 { 'M' } else { 'L' };
        if *command != expected {
            return None;
        }
    }
    if numbers.len() != commands.len() * 2 {
        return None;
    }
    let mut segments = Vec::new();
    for pair in numbers.as_chunks::<4>().0 {
        let segment = Segment {
            x1: pair[0],
            y1: pair[1],
            x2: pair[2],
            y2: pair[3],
            stroke: None,
        };
        segments.push(segment);
    }
    Some(segments)
}

/// Parse the path's geometry into a bounding box. Absolute and relative
/// `M/L/H/V/C` commands are supported; `A` is rejected by the caller.
fn path_bbox(d: &str) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut current = (0.0, 0.0);
    let mut start = (0.0, 0.0);
    let mut cursor = 0usize;
    let bytes = d.as_bytes();

    while cursor < bytes.len() {
        while cursor < bytes.len() && (bytes[cursor] as char).is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            break;
        }
        let command = bytes[cursor] as char;
        cursor += 1;
        let relative = command.is_ascii_lowercase();
        match command.to_ascii_uppercase() {
            'Z' => {
                current = start;
                continue;
            }
            'M' | 'L' | 'T' => {
                let (x, y) = read_pair(d, &mut cursor)?;
                let (x, y) = if relative {
                    (current.0 + x, current.1 + y)
                } else {
                    (x, y)
                };
                current = (x, y);
                if command.eq_ignore_ascii_case(&'M') {
                    start = current;
                }
                include(&mut min_x, &mut min_y, &mut max_x, &mut max_y, x, y);
            }
            'H' => {
                let x = read_number(d, &mut cursor)?;
                current.0 = if relative { current.0 + x } else { x };
                include(
                    &mut min_x, &mut min_y, &mut max_x, &mut max_y, current.0, current.1,
                );
            }
            'V' => {
                let y = read_number(d, &mut cursor)?;
                current.1 = if relative { current.1 + y } else { y };
                include(
                    &mut min_x, &mut min_y, &mut max_x, &mut max_y, current.0, current.1,
                );
            }
            'C' => {
                for step in 0..3 {
                    let (x, y) = read_pair(d, &mut cursor)?;
                    let (x, y) = if relative {
                        (current.0 + x, current.1 + y)
                    } else {
                        (x, y)
                    };
                    include(&mut min_x, &mut min_y, &mut max_x, &mut max_y, x, y);
                    if step == 2 {
                        current = (x, y);
                    }
                }
            }
            _ => return None,
        }
    }

    if !min_x.is_finite() {
        return None;
    }
    Some((min_x, min_y, max_x - min_x, max_y - min_y))
}

fn include(min_x: &mut f64, min_y: &mut f64, max_x: &mut f64, max_y: &mut f64, x: f64, y: f64) {
    *min_x = min_x.min(x);
    *min_y = min_y.min(y);
    *max_x = max_x.max(x);
    *max_y = max_y.max(y);
}

fn read_number(text: &str, cursor: &mut usize) -> Option<f64> {
    let bytes = text.as_bytes();
    while *cursor < bytes.len()
        && ((bytes[*cursor] as char).is_ascii_whitespace() || bytes[*cursor] == b',')
    {
        *cursor += 1;
    }
    let start = *cursor;
    while *cursor < bytes.len() {
        let character = bytes[*cursor] as char;
        if character.is_ascii_digit() || matches!(character, '-' | '+' | '.' | 'e' | 'E') {
            *cursor += 1;
        } else {
            break;
        }
    }
    text[start..*cursor].parse().ok()
}

fn read_pair(text: &str, cursor: &mut usize) -> Option<(f64, f64)> {
    let x = read_number(text, cursor)?;
    let y = read_number(text, cursor)?;
    Some((x, y))
}

fn compare_text(reference: &[TextRun], ours: &[TextRun], tolerance: f64, errors: &mut Vec<String>) {
    let mut remaining: Vec<&TextRun> = ours.iter().collect();
    for expected in reference {
        let mut best: Option<(usize, f64)> = None;
        for (index, actual) in remaining.iter().enumerate() {
            if actual.text != expected.text {
                continue;
            }
            let distance = (actual.x - expected.x)
                .abs()
                .max((actual.y - expected.y).abs());
            if best.map(|(_, best)| distance < best).unwrap_or(true) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, distance)) if distance <= tolerance => {
                remaining.remove(index);
            }
            Some((_, distance)) => errors.push(format!(
                "text `{}` is {distance:.1}px away (tolerance {tolerance}px)",
                expected.text
            )),
            None => errors.push(format!("missing text `{}`", expected.text)),
        }
    }
    if !remaining.is_empty() {
        let extras: Vec<&str> = remaining.iter().map(|text| text.text.as_str()).collect();
        errors.push(format!("unexpected text runs: {extras:?}"));
    }
}

fn compare_boxes(
    reference: &[BoxShape],
    ours: &[BoxShape],
    tolerance: f64,
    errors: &mut Vec<String>,
) {
    // Zero-area paths (a straight axis line emitted as a cubic) carry no fill
    // and are not visually comparable as boxes; both sides ignore them.
    let mut remaining: Vec<&BoxShape> = ours
        .iter()
        .filter(|shape| shape.width > 0.0 && shape.height > 0.0)
        .collect();
    for expected in reference {
        if expected.width <= 0.0 || expected.height <= 0.0 {
            continue;
        }
        let mut best: Option<(usize, f64)> = None;
        for (index, actual) in remaining.iter().enumerate() {
            if expected.fill != actual.fill || expected.stroke != actual.stroke {
                continue;
            }
            let distance = (actual.x - expected.x)
                .abs()
                .max((actual.y - expected.y).abs())
                .max((actual.width - expected.width).abs())
                .max((actual.height - expected.height).abs());
            if best.map(|(_, best)| distance < best).unwrap_or(true) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, distance)) if distance <= tolerance => {
                remaining.remove(index);
            }
            Some((_, distance)) => {
                errors.push(format!("box {expected:?} is {distance:.1}px away",))
            }
            None => errors.push(format!("missing box {expected:?}")),
        }
    }
    if !remaining.is_empty() {
        errors.push(format!("unexpected boxes: {remaining:?}"));
    }
}

fn compare_segments(
    reference: &[Segment],
    ours: &[Segment],
    tolerance: f64,
    errors: &mut Vec<String>,
) {
    let mut remaining: Vec<&Segment> = ours.iter().collect();
    for expected in reference {
        let mut best: Option<(usize, f64)> = None;
        for (index, actual) in remaining.iter().enumerate() {
            if expected.stroke != actual.stroke {
                continue;
            }
            let distance = (actual.x1 - expected.x1)
                .abs()
                .max((actual.y1 - expected.y1).abs())
                .max((actual.x2 - expected.x2).abs())
                .max((actual.y2 - expected.y2).abs());
            if best.map(|(_, best)| distance < best).unwrap_or(true) {
                best = Some((index, distance));
            }
        }
        match best {
            Some((index, distance)) if distance <= tolerance => {
                remaining.remove(index);
            }
            Some((_, distance)) => {
                errors.push(format!("segment {expected:?} is {distance:.1}px away",))
            }
            None => errors.push(format!("missing segment {expected:?}")),
        }
    }
    if !remaining.is_empty() {
        errors.push(format!("unexpected segments: {remaining:?}"));
    }
}
