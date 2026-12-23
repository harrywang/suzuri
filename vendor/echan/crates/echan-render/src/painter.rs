// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Painter contract and the canonical SVG painter.
//!
//! `SvgPainter` is the vector output and the correctness reference; `echan-gpu`
//! implements the same trait for editor embedding (M2).

use std::fmt;

use crate::scene::{
    ChartScene, LinearGradient, RadialGradient, SceneCommand, Shadow, TextBaseline,
};

/// A painter could not serialize the scene.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PainterError {
    message: String,
}

impl PainterError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for PainterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PainterError {}

/// Deterministic text measurement (D14).
///
/// Implementations must not consult the host system: the same option document
/// has to measure the same on every machine. The default implementation uses
/// the advance-width table of the bundled sans-serif face, expressed in em
/// units, with a 0.6 em fallback for characters outside the table.
pub trait TextMeasurer {
    /// Return `(advance_width, line_height)` in CSS pixels.
    fn measure(&self, text: &str, font_size: f64) -> (f64, f64);

    /// Line height for one line of text at `font_size`.
    fn line_height(&self, font_size: f64) -> f64 {
        (font_size * 1.2).round()
    }
}

/// Bundled deterministic metrics for Latin text.
///
/// The ratios mirror zrender 6.0.0's `DEFAULT_TEXT_WIDTH_MAP`
/// (`src/core/platform.ts`), the fallback zrender measures with when no canvas
/// context exists — exactly the path taken by the Node SSR reference capture
/// (D16). Mirroring it keeps text extents source-backed rather than tuned per
/// fixture; a browser with a real font differs slightly, which stays a
/// documented residual.
#[derive(Debug, Default, Clone, Copy)]
pub struct BundledTextMeasurer;

impl TextMeasurer for BundledTextMeasurer {
    fn measure(&self, text: &str, font_size: f64) -> (f64, f64) {
        let mut advance = 0.0;
        for character in text.chars() {
            advance += em_advance(character);
        }
        (
            (advance * font_size * 1000.0).round() / 1000.0,
            self.line_height(font_size),
        )
    }
}

/// Advance ratios (em) for ASCII 32..=126.
///
/// zrender 6.0.0 `DEFAULT_TEXT_WIDTH_MAP` (`src/core/platform.ts`). Characters
/// outside the table count as one em, as zrender does
/// (`preCalcWidth == null ? fontSize`).
const SSR_ADVANCE: [f64; 95] = [
    0.28, 0.28, 0.35, 0.56, 0.56, 0.89, 0.67, 0.19, 0.33, 0.33, 0.39, 0.58, 0.28, 0.33, 0.28, 0.28,
    0.56, 0.56, 0.56, 0.56, 0.56, 0.56, 0.56, 0.56, 0.56, 0.56, 0.28, 0.28, 0.58, 0.58, 0.58, 0.56,
    1.02, 0.67, 0.67, 0.72, 0.72, 0.67, 0.61, 0.78, 0.72, 0.28, 0.50, 0.67, 0.56, 0.83, 0.72, 0.78,
    0.67, 0.78, 0.72, 0.67, 0.61, 0.72, 0.67, 0.94, 0.67, 0.67, 0.61, 0.28, 0.28, 0.28, 0.47, 0.56,
    0.33, 0.56, 0.56, 0.50, 0.56, 0.56, 0.28, 0.56, 0.56, 0.22, 0.22, 0.50, 0.22, 0.83, 0.56, 0.56,
    0.56, 0.56, 0.33, 0.50, 0.28, 0.56, 0.50, 0.72, 0.50, 0.50, 0.50, 0.33, 0.26, 0.33, 0.58,
];

fn em_advance(character: char) -> f64 {
    let code = character as u32;
    if (32..=126).contains(&code) {
        SSR_ADVANCE[(code - 32) as usize]
    } else {
        // zrender falls back to one em for characters outside the map.
        1.0
    }
}

/// Serializes a `ChartScene` for one output backend.
pub trait ChartPainter {
    fn paint(&self, scene: &ChartScene) -> Result<String, PainterError>;
}

/// Canonical SVG painter with stable element order and fixed float formatting.
#[derive(Debug, Default, Clone, Copy)]
pub struct SvgPainter;

impl ChartPainter for SvgPainter {
    fn paint(&self, scene: &ChartScene) -> Result<String, PainterError> {
        let viewport = scene.viewport;
        if !viewport.width.is_finite()
            || !viewport.height.is_finite()
            || viewport.width <= 0.0
            || viewport.height <= 0.0
        {
            return Err(PainterError::new(format!(
                "invalid viewport {}x{}",
                viewport.width, viewport.height
            )));
        }

        let mut svg = String::new();
        svg.push_str(&format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\n",
            w = num(viewport.width),
            h = num(viewport.height),
        ));

        if let Some(background) = &scene.background {
            svg.push_str(&format!(
                "  <rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"{fill}\"/>\n",
                w = num(viewport.width),
                h = num(viewport.height),
                fill = escape(background),
            ));
        }

        let mut filters = FilterRegistry::default();
        let mut gradients = GradientRegistry::default();
        for command in &scene.commands {
            match command {
                SceneCommand::Rect {
                    x,
                    y,
                    width,
                    height,
                    rx,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                } => {
                    svg.push_str(&format!(
                        "  <rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"",
                        num(*x),
                        num(*y),
                        num(*width),
                        num(*height),
                    ));
                    if *rx > 0.0 {
                        svg.push_str(&format!(" rx=\"{}\"", num(*rx)));
                    }
                    push_paint(&mut svg, fill, *fill_opacity, stroke, *stroke_width, None);
                    svg.push_str("/>\n");
                }
                SceneCommand::Circle {
                    cx,
                    cy,
                    r,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                } => {
                    svg.push_str(&format!(
                        "  <circle cx=\"{}\" cy=\"{}\" r=\"{}\"",
                        num(*cx),
                        num(*cy),
                        num(*r),
                    ));
                    push_paint(&mut svg, fill, *fill_opacity, stroke, *stroke_width, None);
                    svg.push_str("/>\n");
                }
                SceneCommand::Path {
                    d,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                    stroke_dash,
                } => {
                    svg.push_str(&format!("  <path d=\"{}\"", escape(d)));
                    push_paint(&mut svg, fill, *fill_opacity, stroke, *stroke_width, None);
                    if let Some(pattern) = stroke_dash {
                        let dashes: Vec<String> = pattern.iter().map(|value| num(*value)).collect();
                        svg.push_str(&format!(" stroke-dasharray=\"{}\"", dashes.join(",")));
                    }
                    svg.push_str("/>\n");
                }
                SceneCommand::PathStroke {
                    d,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                    stroke_dash,
                    stroke_opacity,
                    stroke_linecap,
                    stroke_linejoin,
                } => {
                    svg.push_str(&format!("  <path d=\"{}\"", escape(d)));
                    push_paint(
                        &mut svg,
                        fill,
                        *fill_opacity,
                        stroke,
                        *stroke_width,
                        *stroke_opacity,
                    );
                    if let Some(cap) = stroke_linecap {
                        svg.push_str(&format!(" stroke-linecap=\"{}\"", escape(cap)));
                    }
                    if let Some(join) = stroke_linejoin {
                        svg.push_str(&format!(" stroke-linejoin=\"{}\"", escape(join)));
                    }
                    if let Some(pattern) = stroke_dash {
                        let dashes: Vec<String> = pattern.iter().map(|value| num(*value)).collect();
                        svg.push_str(&format!(" stroke-dasharray=\"{}\"", dashes.join(",")));
                    }
                    svg.push_str("/>\n");
                }
                SceneCommand::PathStyled {
                    d,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                    stroke_dash,
                    transform,
                    shadow,
                } => {
                    svg.push_str(&format!("  <path d=\"{}\"", escape(d)));
                    if let Some(matrix) = transform {
                        svg.push_str(&format!(
                            " transform=\"matrix({},{},{},{},{},{})\"",
                            num(matrix[0]),
                            num(matrix[1]),
                            num(matrix[2]),
                            num(matrix[3]),
                            num(matrix[4]),
                            num(matrix[5])
                        ));
                    }
                    push_paint(&mut svg, fill, *fill_opacity, stroke, *stroke_width, None);
                    if let Some(pattern) = stroke_dash {
                        let dashes: Vec<String> = pattern.iter().map(|value| num(*value)).collect();
                        svg.push_str(&format!(" stroke-dasharray=\"{}\"", dashes.join(",")));
                    }
                    push_filter(&mut svg, &mut filters, shadow);
                    svg.push_str("/>\n");
                }
                SceneCommand::CircleStyled {
                    cx,
                    cy,
                    r,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                    shadow,
                } => {
                    svg.push_str(&format!(
                        "  <circle cx=\"{}\" cy=\"{}\" r=\"{}\"",
                        num(*cx),
                        num(*cy),
                        num(*r),
                    ));
                    push_paint(&mut svg, fill, *fill_opacity, stroke, *stroke_width, None);
                    push_filter(&mut svg, &mut filters, shadow);
                    svg.push_str("/>\n");
                }
                SceneCommand::GradientPath {
                    d,
                    gradient,
                    fill_opacity,
                } => {
                    let id = gradients.id_for(&GradientDef::Linear(gradient.clone()));
                    svg.push_str(&format!("  <path d=\"{}\"", escape(d)));
                    push_paint(
                        &mut svg,
                        &Some(format!("url(#{id})")),
                        *fill_opacity,
                        &None,
                        0.0,
                        None,
                    );
                    svg.push_str("/>\n");
                }
                SceneCommand::RadialGradientPath {
                    d,
                    gradient,
                    fill_opacity,
                } => {
                    let id = gradients.id_for(&GradientDef::Radial(gradient.clone()));
                    svg.push_str(&format!("  <path d=\"{}\"", escape(d)));
                    push_paint(
                        &mut svg,
                        &Some(format!("url(#{id})")),
                        *fill_opacity,
                        &None,
                        0.0,
                        None,
                    );
                    svg.push_str("/>\n");
                }
                SceneCommand::Polyline {
                    points,
                    stroke,
                    stroke_width,
                    stroke_dash,
                } => {
                    let list: Vec<String> = points
                        .iter()
                        .map(|(x, y)| format!("{} {}", num(*x), num(*y)))
                        .collect();
                    svg.push_str(&format!("  <polyline points=\"{}\"", list.join(" ")));
                    push_paint(&mut svg, &None, None, stroke, *stroke_width, None);
                    if let Some(pattern) = stroke_dash {
                        let dashes: Vec<String> = pattern.iter().map(|value| num(*value)).collect();
                        svg.push_str(&format!(" stroke-dasharray=\"{}\"", dashes.join(",")));
                    }
                    svg.push_str("/>\n");
                }
                SceneCommand::Text {
                    x,
                    y,
                    text,
                    fill,
                    fill_opacity,
                    stroke,
                    stroke_width,
                    stroke_opacity,
                    font_size,
                    font_weight,
                    anchor,
                    baseline,
                    rotate,
                } => {
                    // ECharts' SVG output declares the generic family. echan's
                    // rasterizer maps `sans-serif` to the bundled Liberation Sans,
                    // so PNG/JPEG output is unchanged; hosts such as Suzuri map it
                    // to their own UI font.
                    svg.push_str(&format!(
                        "  <text x=\"{}\" y=\"{}\" fill=\"{}\" font-family=\"sans-serif\"",
                        num(*x),
                        num(*y),
                        escape(fill),
                    ));
                    if let Some(opacity) = fill_opacity {
                        svg.push_str(&format!(" fill-opacity=\"{}\"", num(*opacity)));
                    }
                    if let Some(stroke) = stroke {
                        svg.push_str(&format!(
                            " stroke=\"{}\" stroke-width=\"{}\" paint-order=\"stroke\"",
                            escape(stroke),
                            num(*stroke_width)
                        ));
                        if let Some(opacity) = stroke_opacity {
                            svg.push_str(&format!(" stroke-opacity=\"{}\"", num(*opacity)));
                        }
                    }
                    if let Some(weight) = font_weight {
                        svg.push_str(&format!(" font-weight=\"{}\"", escape(weight)));
                    }
                    svg.push_str(&format!(
                        " font-size=\"{}\" text-anchor=\"{}\"",
                        num(*font_size),
                        anchor.as_svg(),
                    ));
                    if *baseline != TextBaseline::Alphabetic {
                        svg.push_str(&format!(" dominant-baseline=\"{}\"", baseline.as_svg()));
                    }
                    if *rotate != 0.0 {
                        svg.push_str(&format!(
                            " transform=\"rotate({} {} {})\"",
                            num(*rotate),
                            num(*x),
                            num(*y)
                        ));
                    }
                    svg.push('>');
                    svg.push_str(&escape(text));
                    svg.push_str("</text>\n");
                }
            }
        }

        gradients.write(&mut svg);
        filters.write(&mut svg);
        svg.push_str("</svg>\n");
        Ok(svg)
    }
}

/// Gradient paint definitions, deduplicated by their parameters like zrender's
/// SVG writer reuses gradient definitions.
#[derive(Debug, Clone, PartialEq)]
enum GradientDef {
    Linear(LinearGradient),
    Radial(RadialGradient),
}

#[derive(Debug, Default)]
struct GradientRegistry {
    entries: Vec<(GradientDef, String)>,
}

impl GradientRegistry {
    fn id_for(&mut self, gradient: &GradientDef) -> String {
        if let Some((_, id)) = self
            .entries
            .iter()
            .find(|(existing, _)| existing == gradient)
        {
            return id.clone();
        }
        let id = format!("gradient{}", self.entries.len());
        self.entries.push((gradient.clone(), id.clone()));
        id
    }

    fn write(&self, svg: &mut String) {
        if self.entries.is_empty() {
            return;
        }
        svg.push_str("  <defs>\n");
        for (gradient, id) in &self.entries {
            match gradient {
                GradientDef::Linear(gradient) => {
                    svg.push_str(&format!(
                        "    <linearGradient id=\"{}\" gradientUnits=\"objectBoundingBox\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\">\n",
                        escape(id),
                        num(gradient.x1),
                        num(gradient.y1),
                        num(gradient.x2),
                        num(gradient.y2),
                    ));
                    for (offset, color) in &gradient.stops {
                        svg.push_str(&format!(
                            "      <stop offset=\"{}%\" stop-color=\"{}\"/>\n",
                            num(offset * 100.0),
                            escape(color)
                        ));
                    }
                    svg.push_str("    </linearGradient>\n");
                }
                GradientDef::Radial(gradient) => {
                    svg.push_str(&format!(
                        "    <radialGradient id=\"{}\" gradientUnits=\"objectBoundingBox\" cx=\"{}\" cy=\"{}\" r=\"{}\">\n",
                        escape(id),
                        num(gradient.cx),
                        num(gradient.cy),
                        num(gradient.r),
                    ));
                    for (offset, color, opacity) in &gradient.stops {
                        svg.push_str(&format!(
                            "      <stop offset=\"{}%\" stop-color=\"{}\" stop-opacity=\"{}\"/>\n",
                            num(offset * 100.0),
                            escape(color),
                            num(*opacity)
                        ));
                    }
                    svg.push_str("    </radialGradient>\n");
                }
            }
        }
        svg.push_str("  </defs>\n");
    }
}

/// Drop-shadow filters, deduplicated by their parameters like zrender's
/// `shadowCache` (`svg/graphic.ts`).
#[derive(Debug, Default)]
struct FilterRegistry {
    entries: Vec<(Shadow, String)>,
}

impl FilterRegistry {
    fn id_for(&mut self, shadow: &Shadow) -> String {
        if let Some((_, id)) = self.entries.iter().find(|(existing, _)| existing == shadow) {
            return id.clone();
        }
        let id = format!("shadow{}", self.entries.len());
        self.entries.push((shadow.clone(), id.clone()));
        id
    }

    fn write(&self, svg: &mut String) {
        if self.entries.is_empty() {
            return;
        }
        svg.push_str("  <defs>\n");
        for (shadow, id) in &self.entries {
            svg.push_str(&format!(
                "    <filter id=\"{}\" x=\"-100%\" y=\"-100%\" width=\"300%\" height=\"300%\">\n      <feDropShadow dx=\"{}\" dy=\"{}\" stdDeviation=\"{} {}\" flood-color=\"{}\" flood-opacity=\"{}\"/>\n    </filter>\n",
                escape(id),
                num(shadow.offset_x),
                num(shadow.offset_y),
                num(shadow.blur / 2.0),
                num(shadow.blur / 2.0),
                escape(&shadow.color),
                num(shadow.opacity)
            ));
        }
        svg.push_str("  </defs>\n");
    }
}

fn push_filter(svg: &mut String, filters: &mut FilterRegistry, shadow: &Option<Shadow>) {
    let Some(shadow) = shadow else {
        return;
    };
    // zrender `svg/helper.ts#hasShadow`.
    if shadow.blur == 0.0 && shadow.offset_x == 0.0 && shadow.offset_y == 0.0 {
        return;
    }
    let id = filters.id_for(shadow);
    svg.push_str(&format!(" filter=\"url(#{})\"", escape(&id)));
}

/// zrender's SVG writer colour normalization (`svg/helper.ts#normalizeColor`):
/// empty/`transparent`/`none` paint nothing, and `rgba(...)` becomes an opaque
/// `rgb(...)` plus a separate opacity.
fn normalize_svg_color(color: &str) -> Option<(String, Option<f64>)> {
    let trimmed = color.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("transparent")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return None;
    }
    if trimmed.to_ascii_lowercase().contains("rgba")
        && let Some((red, green, blue, alpha)) = crate::layout::parse_color(trimmed)
    {
        let opacity = if alpha < 1.0 { Some(alpha) } else { None };
        return Some((
            format!(
                "rgb({},{},{})",
                red.round() as i64,
                green.round() as i64,
                blue.round() as i64
            ),
            opacity,
        ));
    }
    Some((trimmed.to_string(), None))
}

fn combine_opacity(explicit: Option<f64>, color: Option<f64>) -> Option<f64> {
    match (explicit, color) {
        (Some(first), Some(second)) => Some(first * second),
        (Some(first), None) => Some(first),
        (None, Some(second)) => Some(second),
        (None, None) => None,
    }
}

fn push_paint(
    svg: &mut String,
    fill: &Option<String>,
    fill_opacity: Option<f64>,
    stroke: &Option<String>,
    stroke_width: f64,
    stroke_opacity: Option<f64>,
) {
    match fill.as_deref().and_then(normalize_svg_color) {
        Some((color, alpha)) => {
            svg.push_str(&format!(" fill=\"{}\"", escape(&color)));
            if let Some(opacity) = combine_opacity(fill_opacity, alpha) {
                svg.push_str(&format!(" fill-opacity=\"{}\"", num(opacity)));
            }
        }
        None => svg.push_str(" fill=\"none\""),
    }
    if let Some((color, alpha)) = stroke.as_deref().and_then(normalize_svg_color) {
        svg.push_str(&format!(
            " stroke=\"{}\" stroke-width=\"{}\"",
            escape(&color),
            num(stroke_width)
        ));
        if let Some(opacity) = combine_opacity(stroke_opacity, alpha) {
            svg.push_str(&format!(" stroke-opacity=\"{}\"", num(opacity)));
        }
    }
}

/// Fixed float formatting: at most three decimals, trailing zeros removed.
pub fn num(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let mut rendered = format!("{value:.3}");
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

/// Escape text for XML content and attribute values.
///
/// Safe-SVG contract: nothing user-provided can open a tag or an attribute.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Anchor, ChartScene, SceneCommand, Viewport};

    #[test]
    fn paints_an_empty_document() {
        let svg = SvgPainter
            .paint(&ChartScene::new(Viewport::new(320.0, 200.0)))
            .expect("empty scene must paint");
        assert_eq!(
            svg,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"320\" height=\"200\" viewBox=\"0 0 320 200\">\n</svg>\n"
        );
    }

    #[test]
    fn escapes_text_and_attributes() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.commands.push(SceneCommand::Text {
            x: 1.0,
            y: 2.0,
            text: "<script>\"x\"&</script>".to_string(),
            fill: "#fff".to_string(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size: 12.0,
            font_weight: None,
            anchor: Anchor::Start,
            baseline: TextBaseline::Central,
            rotate: 0.0,
        });
        let svg = SvgPainter.paint(&scene).expect("scene must paint");
        assert!(svg.contains("&lt;script&gt;&quot;x&quot;&amp;&lt;/script&gt;"));
        assert!(!svg.contains("<script>"));
    }

    #[test]
    fn text_declares_the_default_font_family() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Text {
            x: 1.0,
            y: 2.0,
            text: "axis".into(),
            fill: "#fff".into(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size: 12.0,
            font_weight: None,
            anchor: Anchor::Start,
            baseline: TextBaseline::Central,
            rotate: 0.0,
        });
        let svg = SvgPainter.paint(&scene).expect("paint");
        assert!(svg.contains(r#"font-family="sans-serif""#));
    }

    #[test]
    fn rejects_a_degenerate_viewport() {
        let scene = ChartScene::new(Viewport::new(0.0, 200.0));
        assert!(SvgPainter.paint(&scene).is_err());
    }

    #[test]
    fn formats_floats_deterministically() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(1.5), "1.5");
        assert_eq!(num(-0.0), "0");
        assert_eq!(num(1.0 / 3.0), "0.333");
    }

    #[test]
    fn text_measurement_is_deterministic() {
        let measurer = BundledTextMeasurer;
        assert_eq!(
            measurer.measure("abcd", 12.0),
            measurer.measure("abcd", 12.0)
        );
        assert!(measurer.measure("abcd", 12.0).0 > 0.0);
        assert_eq!(measurer.line_height(12.0), 14.0);
    }

    #[test]
    fn text_advance_matches_the_zrender_ssr_map() {
        let measurer = BundledTextMeasurer;
        // zrender 6.0.0 `DEFAULT_TEXT_WIDTH_MAP` (`src/core/platform.ts`):
        // C=0.72, P=0.67, U=0.72 em at 12px.
        assert!((measurer.measure("CPU", 12.0).0 - 25.32).abs() < 1e-9);
        // 'L' is 0.56em (a plain Arial table would say 0.667em).
        assert!((measurer.measure("L", 12.0).0 - 6.72).abs() < 1e-9);
        // Unknown characters fall back to one em, as zrender does.
        assert!((measurer.measure("国", 12.0).0 - 12.0).abs() < 1e-9);
    }
}
