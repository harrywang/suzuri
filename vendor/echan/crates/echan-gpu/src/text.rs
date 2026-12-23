// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Glyph outlines for rotated text.
//!
//! GPUI 0.2.2 paints a shaped line only upright: [`gpui::ShapedLine::paint`] has
//! no transform and `Window::paint_glyph` hardcodes an identity sprite
//! transform. Rotated labels are therefore converted to filled paths with
//! `rustybuzz` shaping and `ttf-parser` outlines, using the same bundled
//! Liberation Sans faces as the SVG raster reference.

use echan_render::{Anchor, PainterError, TextBaseline};
use gpui::{Bounds, PathBuilder, Pixels, Point, point, px, size};
use rustybuzz::{Face, UnicodeBuffer};

use crate::compat::GpuiPath;
use crate::painter::contains_cjk;

const REGULAR: &[u8] = include_bytes!("../../../assets/fonts/LiberationSans-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../../assets/fonts/LiberationSans-Bold.ttf");

/// A filled glyph path and its exact device-independent bounds.
pub(crate) struct TextOutline {
    pub path: GpuiPath,
    /// Exact outline bounds; the rotation tests assert orientation against them.
    #[allow(dead_code)]
    pub bounds: Bounds<Pixels>,
}

/// Converts one text run into a filled path rotated clockwise around `pivot`.
///
/// Returns `None` for empty text, non-positive font sizes, and CJK runs: the
/// bundled faces have no CJK coverage, and the caller falls back to GPUI's
/// upright line painting for those.
pub(crate) fn outline_text(
    text: &str,
    font_size: f32,
    bold: bool,
    anchor: Anchor,
    baseline: TextBaseline,
    rotate: f32,
    pivot: Point<Pixels>,
) -> Result<Option<TextOutline>, PainterError> {
    if text.trim().is_empty()
        || contains_cjk(text)
        || !font_size.is_finite()
        || font_size <= 0.0
        || !rotate.is_finite()
    {
        return Ok(None);
    }

    let bytes = if bold { BOLD } else { REGULAR };
    let face = Face::from_slice(bytes, 0)
        .ok_or_else(|| PainterError::new("bundled font face is unreadable"))?;
    // Never outline a missing glyph as `.notdef`: upright text uses GPUI's
    // host fallback, so the caller keeps that path for uncovered characters.
    if !text
        .chars()
        .all(|ch| ch.is_whitespace() || face.glyph_index(ch).is_some())
    {
        return Ok(None);
    }

    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_direction(rustybuzz::Direction::LeftToRight);
    buffer.guess_segment_properties();
    let glyphs = rustybuzz::shape(&face, &[], buffer);

    let units_per_em = face.units_per_em() as f32;
    if units_per_em <= 0.0 {
        return Ok(None);
    }
    let scale = font_size / units_per_em;

    let width: f32 = glyphs
        .glyph_positions()
        .iter()
        .map(|position| position.x_advance as f32)
        .sum::<f32>()
        * scale;
    let ascent = face.ascender() as f32 * scale;
    let descent = -(face.descender() as f32) * scale;

    let dx = match anchor {
        Anchor::Start => 0.0,
        Anchor::Middle => -width * 0.5,
        Anchor::End => -width,
    };
    // Match `ShapedLine::paint` at `line_height == ascent + descent`: the
    // painted baseline sits at the anchor plus the chosen vertical offset.
    let pivot_y = f32::from(pivot.y);
    let baseline_y = match baseline {
        TextBaseline::Alphabetic => pivot_y,
        TextBaseline::Central => pivot_y + (ascent - descent) * 0.5,
        TextBaseline::Top => pivot_y + ascent,
        TextBaseline::Bottom => pivot_y - descent,
    };

    let angle = rotate.to_radians();
    let (sin, cos) = angle.sin_cos();
    let mut builder = PathBuilder::fill();
    let mut pen_x = 0.0f32;
    let mut min = (f32::INFINITY, f32::INFINITY);
    let mut max = (f32::NEG_INFINITY, f32::NEG_INFINITY);

    for (info, position) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
        let origin_x = f32::from(pivot.x) + dx + pen_x + position.x_offset as f32 * scale;
        let origin_y = baseline_y - position.y_offset as f32 * scale;
        let mut outline = Outline {
            builder: &mut builder,
            scale,
            origin_x,
            origin_y,
            pivot,
            sin,
            cos,
            min: &mut min,
            max: &mut max,
        };
        face.outline_glyph(
            rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16),
            &mut outline,
        );
        pen_x += position.x_advance as f32 * scale;
    }

    if !min.0.is_finite() {
        return Ok(None);
    }
    let path = builder
        .build()
        .map_err(|error| PainterError::new(format!("text outline: {error}")))?;
    let bounds = Bounds::new(
        point(px(min.0), px(min.1)),
        size(px(max.0 - min.0), px(max.1 - min.1)),
    );
    Ok(Some(TextOutline { path, bounds }))
}

struct Outline<'a> {
    builder: &'a mut PathBuilder,
    scale: f32,
    origin_x: f32,
    origin_y: f32,
    pivot: Point<Pixels>,
    sin: f32,
    cos: f32,
    min: &'a mut (f32, f32),
    max: &'a mut (f32, f32),
}

impl Outline<'_> {
    fn map(&mut self, x: f32, y: f32) -> Point<Pixels> {
        let unrotated_x = self.origin_x + x * self.scale;
        let unrotated_y = self.origin_y - y * self.scale;
        let pivot_x = f32::from(self.pivot.x);
        let pivot_y = f32::from(self.pivot.y);
        let relative_x = unrotated_x - pivot_x;
        let relative_y = unrotated_y - pivot_y;
        let x = pivot_x + relative_x * self.cos - relative_y * self.sin;
        let y = pivot_y + relative_x * self.sin + relative_y * self.cos;
        self.min.0 = self.min.0.min(x);
        self.min.1 = self.min.1.min(y);
        self.max.0 = self.max.0.max(x);
        self.max.1 = self.max.1.max(y);
        point(px(x), px(y))
    }
}

impl rustybuzz::ttf_parser::OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let to = self.map(x, y);
        self.builder.move_to(to);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let to = self.map(x, y);
        self.builder.line_to(to);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let control = self.map(x1, y1);
        let to = self.map(x, y);
        self.builder.curve_to(to, control);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let control_a = self.map(x1, y1);
        let control_b = self.map(x2, y2);
        let to = self.map(x, y);
        self.builder.cubic_bezier_to(to, control_a, control_b);
    }

    fn close(&mut self) {
        self.builder.close();
    }
}
