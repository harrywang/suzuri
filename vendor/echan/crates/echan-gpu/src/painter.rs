// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! `ChartScene` → GPUI paint operations.
//!
//! Planning is pure: it resolves colours and builds tessellated paths without a
//! window, so the mapping is unit-testable headless. Painting only walks the
//! planned operations and hands them to GPUI.

use std::borrow::Cow;

use echan_render::{Anchor, ChartScene, PainterError, SceneCommand, TextBaseline};
use gpui::{
    App, BorderStyle, Bounds, Corners, Edges, Font, FontStyle, FontWeight, Hsla, Pixels, Point,
    SharedString, TextRun, Window, point, px, quad, size, transparent_black,
};

use crate::color::hsla;
use crate::compat::{GpuiPath, paint_line};
use crate::path;

/// One planned paint operation.
#[derive(Debug, Clone)]
pub(crate) enum GpuOp {
    FillQuad {
        bounds: Bounds<Pixels>,
        radius: Pixels,
        color: Hsla,
    },
    StrokeQuad {
        bounds: Bounds<Pixels>,
        radius: Pixels,
        width: Pixels,
        color: Hsla,
    },
    FillPath {
        path: GpuiPath,
        color: Hsla,
    },
    StrokePath {
        path: GpuiPath,
        color: Hsla,
    },
    Text(TextOp),
}

/// A text run resolved to GPUI's shaping inputs.
#[derive(Debug, Clone)]
pub(crate) struct TextOp {
    pub x: f64,
    pub y: f64,
    pub text: String,
    pub color: Hsla,
    pub font_size: f64,
    pub bold: bool,
    pub anchor: Anchor,
    pub baseline: TextBaseline,
}

/// A scene resolved to paint operations, ready to be painted without re-planning.
///
/// Build it in GPUI's prepaint phase with [`GpuPainter::plan`], then hand it to
/// [`GpuPainter::paint_planned`] in the paint phase.
#[derive(Debug)]
pub struct PlannedScene(Vec<GpuOp>);

/// Plans the paint operations for one scene at `origin`.
pub(crate) fn plan_scene(
    scene: &ChartScene,
    origin: Point<Pixels>,
) -> Result<Vec<GpuOp>, PainterError> {
    let mut ops = Vec::new();
    let offset_x = f32::from(origin.x);
    let offset_y = f32::from(origin.y);

    if let Some(background) = &scene.background {
        ops.push(GpuOp::FillQuad {
            bounds: Bounds::new(
                origin,
                size(
                    px(scene.viewport.width as f32),
                    px(scene.viewport.height as f32),
                ),
            ),
            radius: px(0.0),
            color: color_or_black(background, None),
        });
    }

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
                let bounds = Bounds::new(
                    point(px(offset_x + *x as f32), px(offset_y + *y as f32)),
                    size(px(*width as f32), px(*height as f32)),
                );
                if let Some(fill) = fill {
                    ops.push(GpuOp::FillQuad {
                        bounds,
                        radius: px(*rx as f32),
                        color: color_or_black(fill, *fill_opacity),
                    });
                }
                if let Some(stroke) = stroke
                    && *stroke_width > 0.0
                    && *width > 0.0
                    && *height > 0.0
                {
                    // GPUI paints a quad border inside the quad. Expanding the
                    // quad by half the stroke width puts the painted band across
                    // the SVG edge, matching SVG's centred stroke.
                    let outset = (*stroke_width / 2.0) as f32;
                    let stroke_bounds = Bounds::new(
                        point(
                            px(offset_x + *x as f32 - outset),
                            px(offset_y + *y as f32 - outset),
                        ),
                        size(
                            px(*width as f32 + 2.0 * outset),
                            px(*height as f32 + 2.0 * outset),
                        ),
                    );
                    ops.push(GpuOp::StrokeQuad {
                        bounds: stroke_bounds,
                        radius: if *rx > 0.0 {
                            px(*rx as f32 + outset)
                        } else {
                            px(0.0)
                        },
                        width: px(*stroke_width as f32),
                        color: color_or_black(stroke, None),
                    });
                }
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
                let cx = offset_x + *cx as f32;
                let cy = offset_y + *cy as f32;
                let radius = *r as f32;
                if let Some(fill) = fill {
                    ops.push(GpuOp::FillPath {
                        path: path::build_circle(cx, cy, radius, None)?,
                        color: color_or_black(fill, *fill_opacity),
                    });
                }
                if let Some(stroke) = stroke
                    && *stroke_width > 0.0
                {
                    ops.push(GpuOp::StrokePath {
                        path: path::build_circle(cx, cy, radius, Some(*stroke_width))?,
                        color: color_or_black(stroke, None),
                    });
                }
            }
            SceneCommand::Path {
                d,
                fill,
                fill_opacity,
                stroke,
                stroke_width,
                stroke_dash,
            } => {
                push_path(
                    &mut ops,
                    d,
                    fill.as_deref(),
                    *fill_opacity,
                    stroke.as_deref(),
                    *stroke_width,
                    stroke_dash.as_deref(),
                    None,
                    None,
                    None,
                    None,
                )?;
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
                push_path(
                    &mut ops,
                    d,
                    fill.as_deref(),
                    *fill_opacity,
                    stroke.as_deref(),
                    *stroke_width,
                    stroke_dash.as_deref(),
                    *stroke_opacity,
                    stroke_linecap.as_deref(),
                    stroke_linejoin.as_deref(),
                    None,
                )?;
            }
            SceneCommand::PathStyled {
                d,
                fill,
                fill_opacity,
                stroke,
                stroke_width,
                stroke_dash,
                transform,
                ..
            } => {
                push_path(
                    &mut ops,
                    d,
                    fill.as_deref(),
                    *fill_opacity,
                    stroke.as_deref(),
                    *stroke_width,
                    stroke_dash.as_deref(),
                    None,
                    None,
                    None,
                    *transform,
                )?;
            }
            SceneCommand::CircleStyled {
                cx,
                cy,
                r,
                fill,
                fill_opacity,
                stroke,
                stroke_width,
                ..
            } => {
                let cx = offset_x + *cx as f32;
                let cy = offset_y + *cy as f32;
                let radius = *r as f32;
                if let Some(fill) = fill {
                    ops.push(GpuOp::FillPath {
                        path: path::build_circle(cx, cy, radius, None)?,
                        color: color_or_black(fill, *fill_opacity),
                    });
                }
                if let Some(stroke) = stroke
                    && *stroke_width > 0.0
                {
                    ops.push(GpuOp::StrokePath {
                        path: path::build_circle(cx, cy, radius, Some(*stroke_width))?,
                        color: color_or_black(stroke, None),
                    });
                }
            }
            SceneCommand::GradientPath {
                d,
                gradient,
                fill_opacity,
            } => {
                if let Some((_, color)) = gradient.stops.first() {
                    ops.push(GpuOp::FillPath {
                        path: path::build_fill(d)?,
                        color: color_or_black(color, *fill_opacity),
                    });
                }
            }
            SceneCommand::RadialGradientPath {
                d,
                gradient,
                fill_opacity,
            } => {
                if let Some((_, color, stop_opacity)) = gradient.stops.first() {
                    let opacity = fill_opacity.unwrap_or(1.0) * *stop_opacity;
                    ops.push(GpuOp::FillPath {
                        path: path::build_fill(d)?,
                        color: color_or_black(color, Some(opacity)),
                    });
                }
            }
            SceneCommand::Polyline {
                points,
                stroke,
                stroke_width,
                stroke_dash,
            } => {
                if let Some(stroke) = stroke
                    && *stroke_width > 0.0
                    && points.len() >= 2
                {
                    ops.push(GpuOp::StrokePath {
                        path: path::build_polyline(
                            points,
                            *stroke_width,
                            stroke_dash.as_deref(),
                            offset_x,
                            offset_y,
                        )?,
                        color: color_or_black(stroke, None),
                    });
                }
            }
            SceneCommand::Text {
                x,
                y,
                text,
                fill,
                fill_opacity,
                font_size,
                font_weight,
                anchor,
                baseline,
                rotate,
                ..
            } => {
                let bold = font_weight
                    .as_deref()
                    .is_some_and(|weight| weight.eq_ignore_ascii_case("bold"));
                let color = color_or_black(fill, *fill_opacity);
                let x = f64::from(offset_x) + *x;
                let y = f64::from(offset_y) + *y;
                if *rotate != 0.0
                    && let Some(outline) = crate::text::outline_text(
                        &normalize_text(text),
                        *font_size as f32,
                        bold,
                        *anchor,
                        *baseline,
                        *rotate as f32,
                        point(px(x as f32), px(y as f32)),
                    )?
                {
                    ops.push(GpuOp::FillPath {
                        path: outline.path,
                        color,
                    });
                    continue;
                }
                ops.push(GpuOp::Text(TextOp {
                    x,
                    y,
                    text: text.clone(),
                    color,
                    font_size: *font_size,
                    bold,
                    anchor: *anchor,
                    baseline: *baseline,
                }));
            }
        }
    }
    Ok(ops)
}

/// Appends the fill and stroke operations of one path command.
#[allow(clippy::too_many_arguments)]
fn push_path(
    ops: &mut Vec<GpuOp>,
    d: &str,
    fill: Option<&str>,
    fill_opacity: Option<f64>,
    stroke: Option<&str>,
    stroke_width: f64,
    dash: Option<&[f64]>,
    stroke_opacity: Option<f64>,
    cap: Option<&str>,
    join: Option<&str>,
    transform: Option<[f64; 6]>,
) -> Result<(), PainterError> {
    if let Some(fill) = fill {
        ops.push(GpuOp::FillPath {
            path: path::build_fill_with_transform(d, transform)?,
            color: color_or_black(fill, fill_opacity),
        });
    }
    if let Some(stroke) = stroke
        && stroke_width > 0.0
    {
        ops.push(GpuOp::StrokePath {
            path: path::build_stroke_with_transform(d, stroke_width, dash, cap, join, transform)?,
            color: color_or_black(stroke, stroke_opacity),
        });
    }
    Ok(())
}

fn color_or_black(color: &str, opacity: Option<f64>) -> Hsla {
    hsla(color, opacity).unwrap_or_else(gpui::black)
}

/// Paints a laid-out scene into a GPUI window.
#[derive(Debug, Default, Clone, Copy)]
pub struct GpuPainter;

impl GpuPainter {
    /// Plans a scene in the prepaint phase.
    pub fn plan(
        &self,
        scene: &ChartScene,
        origin: Point<Pixels>,
    ) -> Result<PlannedScene, PainterError> {
        Ok(PlannedScene(plan_scene(scene, origin)?))
    }

    /// Paints a planned scene in the paint phase.
    pub fn paint_planned(
        &self,
        planned: PlannedScene,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), PainterError> {
        // Resolve the CJK family at most once per paint, and only when a text op
        // actually needs it; enumerating system fonts is not free.
        let cjk_family = planned
            .0
            .iter()
            .any(|op| matches!(op, GpuOp::Text(op) if contains_cjk(&op.text)))
            .then(|| select_cjk_family(&cx.text_system().all_font_names()))
            .flatten();
        for op in planned.0 {
            match op {
                GpuOp::FillQuad {
                    bounds,
                    radius,
                    color,
                } => window.paint_quad(quad(
                    bounds,
                    Corners::all(radius),
                    color,
                    Edges::default(),
                    transparent_black(),
                    BorderStyle::default(),
                )),
                GpuOp::StrokeQuad {
                    bounds,
                    radius,
                    width,
                    color,
                } => window.paint_quad(quad(
                    bounds,
                    Corners::all(radius),
                    transparent_black(),
                    Edges::all(width),
                    color,
                    BorderStyle::default(),
                )),
                GpuOp::FillPath { path, color } | GpuOp::StrokePath { path, color } => {
                    window.paint_path(path, color);
                }
                GpuOp::Text(op) => paint_text(op, cjk_family, window, cx)?,
            }
        }
        Ok(())
    }

    /// Plans and paints a scene in one call.
    ///
    /// Convenience for embedders that do not need to cache the planned scene;
    /// the canvas path uses [`GpuPainter::plan`] and [`GpuPainter::paint_planned`]
    /// so planning stays in prepaint.
    pub fn paint_scene(
        &self,
        scene: &ChartScene,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), PainterError> {
        self.paint_planned(self.plan(scene, origin)?, window, cx)
    }
}

fn paint_text(
    op: TextOp,
    cjk_family: Option<&'static str>,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), PainterError> {
    // SVG applies default `xml:space` processing to `<text>` content and GPUI's
    // `shape_line` rejects newlines (debug assertion). Normalize before shaping.
    let text = normalize_text(&op.text);
    if text.is_empty() {
        return Ok(());
    }
    // GPUI's Linux text system does not use `Font::fallbacks`, so a CJK run
    // selects an installed CJK family directly. Mixed runs use that family for
    // their Latin characters too.
    let family = if contains_cjk(&text) {
        cjk_family.unwrap_or("Liberation Sans")
    } else {
        "Liberation Sans"
    };
    let font = Font {
        family: SharedString::from(family),
        features: Default::default(),
        fallbacks: None,
        weight: if op.bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: FontStyle::Normal,
    };
    let run = TextRun {
        len: text.len(),
        font,
        color: op.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::new(text.as_ref()),
        px(op.font_size as f32),
        &[run],
        None,
    );
    let line_height = line.ascent + line.descent;
    let dx = match op.anchor {
        Anchor::Start => px(0.0),
        Anchor::Middle => line.width * -0.5,
        Anchor::End => line.width * -1.0,
    };
    let dy = match op.baseline {
        TextBaseline::Alphabetic => line.ascent * -1.0,
        TextBaseline::Central => line_height * -0.5,
        TextBaseline::Top => px(0.0),
        TextBaseline::Bottom => line_height * -1.0,
    };
    paint_line(
        &line,
        point(px(op.x as f32) + dx, px(op.y as f32) + dy),
        line_height,
        window,
        cx,
    )
    .map_err(PainterError::new)
}

/// True when the text contains a character that the bundled Latin font cannot
/// shape: CJK ideographs and compatibility ideographs, kana, Hangul, CJK
/// punctuation, and fullwidth forms.
pub(crate) fn contains_cjk(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            u32::from(ch),
            0x1100..=0x11FF   // Hangul Jamo
            | 0x2E80..=0x2FDF // CJK radicals, Kangxi radicals
            | 0x3000..=0x303F // CJK symbols and punctuation
            | 0x3040..=0x30FF // Hiragana and Katakana
            | 0x3130..=0x318F // Hangul compatibility Jamo
            | 0x31F0..=0x31FF // Katakana phonetic extensions
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xA960..=0xA97F // Hangul Jamo Extended-A
            | 0xAC00..=0xD7AF // Hangul syllables
            | 0xF900..=0xFAFF // CJK compatibility ideographs
            | 0xFF00..=0xFFEF // Halfwidth and fullwidth forms
            | 0x20000..=0x3FFFF // CJK Extension B and beyond
        )
    })
}

/// Installed families that can shape CJK text, most preferred first. The list is
/// fixed so layout never depends on discovery order; only membership is probed.
const CJK_FAMILIES: &[&str] = &[
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans CJK KR",
    "Noto Sans CJK TC",
    "Noto Sans SC",
    "Source Han Sans SC",
    "PingFang SC",
    "Hiragino Sans GB",
    "Microsoft YaHei",
    "WenQuanYi Micro Hei",
    "Droid Sans Fallback",
    "Arial Unicode MS",
    "AR PL UMing CN",
];

/// Picks the first preferred CJK family that the text system reports, or `None`
/// when the host has none (CJK text then keeps the Latin family).
fn select_cjk_family(available: &[String]) -> Option<&'static str> {
    CJK_FAMILIES
        .iter()
        .copied()
        .find(|candidate| available.iter().any(|name| name == candidate))
}

/// Applies SVG's default `xml:space` processing to text content: tabs, CR, and LF
/// become spaces, runs of spaces collapse, and leading/trailing spaces are
/// stripped. Borrows the input when it already satisfies those rules.
fn normalize_text(text: &str) -> Cow<'_, str> {
    let is_space = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
    let needs_work = text.bytes().next().is_some_and(is_space)
        || text.bytes().last().is_some_and(is_space)
        || text
            .bytes()
            .any(|byte| matches!(byte, b'\t' | b'\n' | b'\r'))
        || text.contains("  ");
    if !needs_work {
        return Cow::Borrowed(text);
    }

    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t' | '\n' | '\r') {
            pending_space = !out.is_empty();
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use echan_render::Viewport;

    fn origin() -> Point<Pixels> {
        point(px(0.0), px(0.0))
    }

    #[test]
    fn rect_with_fill_and_stroke_plans_two_quads() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Rect {
            x: 10.0,
            y: 10.0,
            width: 50.0,
            height: 20.0,
            rx: 0.0,
            fill: Some("#ff0000".into()),
            fill_opacity: None,
            stroke: Some("#000000".into()),
            stroke_width: 2.0,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        assert_eq!(ops.len(), 2);
        assert!(matches!(ops[0], GpuOp::FillQuad { .. }));
        let GpuOp::StrokeQuad {
            bounds,
            radius,
            width,
            ..
        } = ops[1]
        else {
            panic!("expected a stroke quad");
        };
        assert_eq!(f32::from(bounds.origin.x), 9.0);
        assert_eq!(f32::from(bounds.origin.y), 9.0);
        assert_eq!(f32::from(bounds.size.width), 52.0);
        assert_eq!(f32::from(bounds.size.height), 22.0);
        assert_eq!(f32::from(radius), 0.0);
        assert_eq!(f32::from(width), 2.0);
    }

    #[test]
    fn path_with_fill_and_stroke_plans_two_paths() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Path {
            d: "M0 0L10 10".into(),
            fill: Some("#ff0000".into()),
            fill_opacity: None,
            stroke: Some("#000000".into()),
            stroke_width: 1.0,
            stroke_dash: None,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        assert_eq!(ops.len(), 2);
        assert!(matches!(ops[0], GpuOp::FillPath { .. }));
        assert!(matches!(ops[1], GpuOp::StrokePath { .. }));
    }

    #[test]
    fn gradient_uses_first_stop() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::GradientPath {
            d: "M0 0L10 10Z".into(),
            gradient: echan_render::LinearGradient {
                x1: 0.0,
                y1: 0.0,
                x2: 1.0,
                y2: 0.0,
                stops: vec![(0.0, "#ff0000".into()), (1.0, "#0000ff".into())],
            },
            fill_opacity: None,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        let GpuOp::FillPath { color, .. } = &ops[0] else {
            panic!("expected a fill path");
        };
        assert_eq!(*color, hsla("#ff0000", None).expect("red"));
    }

    #[test]
    fn text_op_keeps_anchor_and_weight() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Text {
            x: 10.0,
            y: 20.0,
            text: "hi".into(),
            fill: "#123456".into(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size: 12.0,
            font_weight: Some("bold".into()),
            anchor: Anchor::Middle,
            baseline: TextBaseline::Central,
            rotate: 0.0,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        let GpuOp::Text(op) = &ops[0] else {
            panic!("expected text");
        };
        assert!(op.bold);
        assert_eq!(op.anchor, Anchor::Middle);
        assert_eq!(op.baseline, TextBaseline::Central);
        assert_eq!(op.text, "hi");
    }

    #[test]
    fn detects_cjk_text() {
        assert!(contains_cjk("北京"));
        assert!(contains_cjk("東京"));
        assert!(contains_cjk("こんにちは"));
        assert!(contains_cjk("한국"));
        assert!(contains_cjk("Ａ"));
        assert!(!contains_cjk("Beijing"));
        assert!(!contains_cjk("café"));
    }

    #[test]
    fn picks_the_first_available_cjk_family() {
        let available = vec![
            "Liberation Sans".to_string(),
            "PingFang SC".to_string(),
            "Noto Sans CJK SC".to_string(),
        ];
        assert_eq!(select_cjk_family(&available), Some("Noto Sans CJK SC"));

        let available = vec!["Liberation Sans".to_string()];
        assert_eq!(select_cjk_family(&available), None);
    }

    #[test]
    fn rotated_text_plans_a_filled_path() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Text {
            x: 10.0,
            y: 20.0,
            text: "axis".into(),
            fill: "#123456".into(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size: 12.0,
            font_weight: None,
            anchor: Anchor::Middle,
            baseline: TextBaseline::Central,
            rotate: -90.0,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        assert!(
            matches!(&ops[0], GpuOp::FillPath { color, .. } if *color == hsla("#123456", None).expect("colour")),
            "rotated text should be planned as a filled glyph path"
        );
    }

    #[test]
    fn upright_text_plans_a_shaped_line() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Text {
            x: 10.0,
            y: 20.0,
            text: "axis".into(),
            fill: "#123456".into(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size: 12.0,
            font_weight: None,
            anchor: Anchor::Start,
            baseline: TextBaseline::Alphabetic,
            rotate: 0.0,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        assert!(matches!(&ops[0], GpuOp::Text(_)));
    }

    #[test]
    fn rotated_text_outline_is_tall() {
        let upright = crate::text::outline_text(
            "axis name",
            12.0,
            false,
            Anchor::Start,
            TextBaseline::Alphabetic,
            0.0,
            point(px(0.0), px(0.0)),
        )
        .expect("outline")
        .expect("Latin text has a bundled outline");
        assert!(upright.bounds.size.width > upright.bounds.size.height);

        let rotated = crate::text::outline_text(
            "axis name",
            12.0,
            false,
            Anchor::Start,
            TextBaseline::Alphabetic,
            90.0,
            point(px(0.0), px(0.0)),
        )
        .expect("outline")
        .expect("Latin text has a bundled outline");
        assert!(
            rotated.bounds.size.height > rotated.bounds.size.width,
            "90 degree rotation should turn width into height: {:?}",
            rotated.bounds
        );
    }

    #[test]
    fn rotated_text_outline_rotates_clockwise() {
        let outline = crate::text::outline_text(
            "axis",
            12.0,
            false,
            Anchor::Start,
            TextBaseline::Alphabetic,
            90.0,
            point(px(0.0), px(0.0)),
        )
        .expect("outline")
        .expect("Latin text has a bundled outline");
        // Clockwise rotation in screen coordinates sends the advance downward.
        assert!(f32::from(outline.bounds.origin.y) > -1.0);
        assert!(
            f32::from(outline.bounds.origin.y) + f32::from(outline.bounds.size.height) > 1.0,
            "advance should run down: {:?}",
            outline.bounds
        );
    }

    #[test]
    fn rotated_text_outline_skips_empty_and_cjk() {
        assert!(
            crate::text::outline_text(
                "  ",
                12.0,
                false,
                Anchor::Start,
                TextBaseline::Alphabetic,
                90.0,
                point(px(0.0), px(0.0)),
            )
            .expect("outline")
            .is_none()
        );
        assert!(
            crate::text::outline_text(
                "北京",
                12.0,
                false,
                Anchor::Start,
                TextBaseline::Alphabetic,
                90.0,
                point(px(0.0), px(0.0)),
            )
            .expect("outline")
            .is_none()
        );
        assert!(
            crate::text::outline_text(
                "\u{1f600}",
                12.0,
                false,
                Anchor::Start,
                TextBaseline::Alphabetic,
                90.0,
                point(px(0.0), px(0.0)),
            )
            .expect("outline")
            .is_none()
        );
    }

    #[test]
    fn normalizes_newlines_before_shaping() {
        assert_eq!(normalize_text("a\nb\rc").as_ref(), "a b c");
        assert_eq!(normalize_text("  a \r\n\t b  ").as_ref(), "a b");
        assert_eq!(normalize_text("a  b").as_ref(), "a b");
        assert!(!normalize_text("a\nb").contains('\n'));
        assert!(matches!(normalize_text("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn rounded_rect_stroke_uses_the_outer_radius() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Rect {
            x: 10.0,
            y: 10.0,
            width: 50.0,
            height: 20.0,
            rx: 4.0,
            fill: None,
            fill_opacity: None,
            stroke: Some("#000000".into()),
            stroke_width: 2.0,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        let GpuOp::StrokeQuad { radius, .. } = ops[0] else {
            panic!("expected a stroke quad");
        };
        assert_eq!(f32::from(radius), 5.0);
    }

    #[test]
    fn circle_plans_a_fill_and_stroke_path() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.push(SceneCommand::Circle {
            cx: 50.0,
            cy: 50.0,
            r: 10.0,
            fill: Some("#ff0000".into()),
            fill_opacity: None,
            stroke: Some("#000000".into()),
            stroke_width: 1.0,
        });
        let ops = plan_scene(&scene, origin()).expect("plan");
        assert_eq!(ops.len(), 2);
        assert!(matches!(ops[0], GpuOp::FillPath { .. }));
        assert!(matches!(ops[1], GpuOp::StrokePath { .. }));
    }

    #[test]
    fn background_plans_a_full_scene_quad() {
        let mut scene = ChartScene::new(Viewport::new(100.0, 100.0));
        scene.background = Some("#ffffff".into());
        let ops = plan_scene(&scene, origin()).expect("plan");
        assert!(matches!(ops[0], GpuOp::FillQuad { .. }));
    }
}
