// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! SVG path data parsing and GPUI path building.
//!
//! Layout emits SVG `d` strings (pie sectors use elliptical arcs, smooth lines
//! use cubics). GPUI's [`gpui::PathBuilder`] accepts the same primitives, so the
//! painter only has to resolve relative commands and smooth-curve reflections.

use echan_render::PainterError;
use gpui::{PathBuilder, Pixels, Transform, point, px};
use svgtypes::{PathParser, PathSegment};

use crate::compat::{GpuiPath, LineCap, LineJoin, stroke_options};

/// One absolute, resolved SVG path segment.
///
/// Relative commands are resolved against the current point, smooth curves are
/// reflected, and quadratic curves are converted to cubics so the GPUI builder
/// only has to map four cases.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Segment {
    MoveTo {
        x: f64,
        y: f64,
    },
    LineTo {
        x: f64,
        y: f64,
    },
    CubicTo {
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        x: f64,
        y: f64,
    },
    ArcTo {
        rx: f64,
        ry: f64,
        x_rotation: f64,
        large_arc: bool,
        sweep: bool,
        x: f64,
        y: f64,
    },
    Close,
}

/// Parses SVG path data into absolute segments.
pub(crate) fn parse(d: &str) -> Result<Vec<Segment>, PainterError> {
    let mut out = Vec::new();
    let mut current = (0.0, 0.0);
    let mut subpath_start = (0.0, 0.0);
    let mut cubic_control: Option<(f64, f64)> = None;
    let mut quadratic_control: Option<(f64, f64)> = None;

    for segment in PathParser::from(d) {
        let segment = segment
            .map_err(|error| PainterError::new(format!("invalid SVG path data: {error}")))?;
        match segment {
            PathSegment::MoveTo { abs, x, y } => {
                let (x, y) = resolve(abs, current, x, y);
                out.push(Segment::MoveTo { x, y });
                current = (x, y);
                subpath_start = (x, y);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::LineTo { abs, x, y } => {
                let (x, y) = resolve(abs, current, x, y);
                out.push(Segment::LineTo { x, y });
                current = (x, y);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::HorizontalLineTo { abs, x } => {
                let x = if abs { x } else { current.0 + x };
                out.push(Segment::LineTo { x, y: current.1 });
                current = (x, current.1);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::VerticalLineTo { abs, y } => {
                let y = if abs { y } else { current.1 + y };
                out.push(Segment::LineTo { x: current.0, y });
                current = (current.0, y);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::CurveTo {
                abs,
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let (c1x, c1y) = resolve(abs, current, x1, y1);
                let (c2x, c2y) = resolve(abs, current, x2, y2);
                let (x, y) = resolve(abs, current, x, y);
                out.push(Segment::CubicTo {
                    c1x,
                    c1y,
                    c2x,
                    c2y,
                    x,
                    y,
                });
                current = (x, y);
                cubic_control = Some((c2x, c2y));
                quadratic_control = None;
            }
            PathSegment::SmoothCurveTo { abs, x2, y2, x, y } => {
                // The first control point is the reflection of the previous
                // cubic's second control point about the current point.
                let (c1x, c1y) = cubic_control
                    .map(|(px, py)| (2.0 * current.0 - px, 2.0 * current.1 - py))
                    .unwrap_or(current);
                let (c2x, c2y) = resolve(abs, current, x2, y2);
                let (x, y) = resolve(abs, current, x, y);
                out.push(Segment::CubicTo {
                    c1x,
                    c1y,
                    c2x,
                    c2y,
                    x,
                    y,
                });
                current = (x, y);
                cubic_control = Some((c2x, c2y));
                quadratic_control = None;
            }
            PathSegment::Quadratic { abs, x1, y1, x, y } => {
                let (qx, qy) = resolve(abs, current, x1, y1);
                let (x, y) = resolve(abs, current, x, y);
                out.push(quadratic_to_cubic(current, (qx, qy), (x, y)));
                current = (x, y);
                cubic_control = None;
                quadratic_control = Some((qx, qy));
            }
            PathSegment::SmoothQuadratic { abs, x, y } => {
                let (qx, qy) = quadratic_control
                    .map(|(px, py)| (2.0 * current.0 - px, 2.0 * current.1 - py))
                    .unwrap_or(current);
                let (x, y) = resolve(abs, current, x, y);
                out.push(quadratic_to_cubic(current, (qx, qy), (x, y)));
                current = (x, y);
                cubic_control = None;
                quadratic_control = Some((qx, qy));
            }
            PathSegment::EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
            } => {
                let (x, y) = resolve(abs, current, x, y);
                // The SVG spec turns a zero-radius arc into a straight line.
                if rx == 0.0 || ry == 0.0 {
                    out.push(Segment::LineTo { x, y });
                } else {
                    out.push(Segment::ArcTo {
                        rx: rx.abs(),
                        ry: ry.abs(),
                        x_rotation: x_axis_rotation,
                        large_arc,
                        sweep,
                        x,
                        y,
                    });
                }
                current = (x, y);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::ClosePath { .. } => {
                out.push(Segment::Close);
                current = subpath_start;
                cubic_control = None;
                quadratic_control = None;
            }
        }
    }
    Ok(out)
}

fn resolve(abs: bool, current: (f64, f64), x: f64, y: f64) -> (f64, f64) {
    if abs {
        (x, y)
    } else {
        (current.0 + x, current.1 + y)
    }
}

/// Converts a quadratic Bézier into the equivalent cubic.
fn quadratic_to_cubic(start: (f64, f64), control: (f64, f64), end: (f64, f64)) -> Segment {
    const TWO_THIRDS: f64 = 2.0 / 3.0;
    Segment::CubicTo {
        c1x: start.0 + (control.0 - start.0) * TWO_THIRDS,
        c1y: start.1 + (control.1 - start.1) * TWO_THIRDS,
        c2x: end.0 + (control.0 - end.0) * TWO_THIRDS,
        c2y: end.1 + (control.1 - end.1) * TWO_THIRDS,
        x: end.0,
        y: end.1,
    }
}

/// Builds a fill path from SVG path data.
pub(crate) fn build_fill(d: &str) -> Result<GpuiPath, PainterError> {
    build(d, PathBuilder::fill())
}

/// Builds a fill path and applies an SVG `matrix(a,b,c,d,e,f)` transform.
pub(crate) fn build_fill_with_transform(
    d: &str,
    transform: Option<[f64; 6]>,
) -> Result<GpuiPath, PainterError> {
    build(d, with_transform(PathBuilder::fill(), transform))
}

/// Builds a stroked path and applies an SVG `matrix(a,b,c,d,e,f)` transform.
pub(crate) fn build_stroke_with_transform(
    d: &str,
    width: f64,
    dash: Option<&[f64]>,
    cap: Option<&str>,
    join: Option<&str>,
    transform: Option<[f64; 6]>,
) -> Result<GpuiPath, PainterError> {
    build(
        d,
        with_transform(stroke_builder(width, dash, cap, join, None), transform),
    )
}

fn stroke_builder(
    width: f64,
    dash: Option<&[f64]>,
    cap: Option<&str>,
    join: Option<&str>,
    transform: Option<[f64; 6]>,
) -> PathBuilder {
    let options = stroke_options(
        width.max(0.0) as f32,
        cap.and_then(line_cap),
        join.and_then(line_join),
    );
    let mut builder =
        PathBuilder::stroke(px(width.max(0.0) as f32)).with_style(gpui::PathStyle::Stroke(options));
    if let Some(dash) = dash {
        let pattern: Vec<Pixels> = dash.iter().map(|value| px(*value as f32)).collect();
        if !pattern.is_empty() {
            builder = builder.dash_array(&pattern);
        }
    }
    with_transform(builder, transform)
}

fn with_transform(mut builder: PathBuilder, transform: Option<[f64; 6]>) -> PathBuilder {
    if let Some([a, b, c, d, e, f]) = transform {
        builder.transform(Transform::new(
            a as f32, b as f32, c as f32, d as f32, e as f32, f as f32,
        ));
    }
    builder
}

fn line_cap(cap: &str) -> Option<LineCap> {
    match cap {
        "butt" => Some(LineCap::Butt),
        "round" => Some(LineCap::Round),
        "square" => Some(LineCap::Square),
        _ => None,
    }
}

fn line_join(join: &str) -> Option<LineJoin> {
    match join {
        "miter" => Some(LineJoin::Miter),
        "round" => Some(LineJoin::Round),
        "bevel" => Some(LineJoin::Bevel),
        _ => None,
    }
}

fn build(d: &str, mut builder: PathBuilder) -> Result<GpuiPath, PainterError> {
    for segment in parse(d)? {
        match segment {
            Segment::MoveTo { x, y } => builder.move_to(point(px(x as f32), px(y as f32))),
            Segment::LineTo { x, y } => builder.line_to(point(px(x as f32), px(y as f32))),
            Segment::CubicTo {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => builder.cubic_bezier_to(
                point(px(x as f32), px(y as f32)),
                point(px(c1x as f32), px(c1y as f32)),
                point(px(c2x as f32), px(c2y as f32)),
            ),
            Segment::ArcTo {
                rx,
                ry,
                x_rotation,
                large_arc,
                sweep,
                x,
                y,
            } => builder.arc_to(
                point(px(rx as f32), px(ry as f32)),
                px(x_rotation as f32),
                large_arc,
                sweep,
                point(px(x as f32), px(y as f32)),
            ),
            Segment::Close => builder.close(),
        }
    }
    builder
        .build()
        .map_err(|error| PainterError::new(format!("cannot build SVG path: {error}")))
}

/// Builds a circle from two half arcs, centred at `(cx, cy)`.
///
/// `stroke_width` selects a stroked path; `None` builds a fill path.
pub(crate) fn build_circle(
    cx: f32,
    cy: f32,
    r: f32,
    stroke_width: Option<f64>,
) -> Result<GpuiPath, PainterError> {
    let mut builder = match stroke_width {
        Some(width) => PathBuilder::stroke(px(width.max(0.0) as f32)),
        None => PathBuilder::fill(),
    };
    if r > 0.0 {
        builder.move_to(point(px(cx + r), px(cy)));
        builder.arc_to(
            point(px(r), px(r)),
            px(0.0),
            false,
            true,
            point(px(cx - r), px(cy)),
        );
        builder.arc_to(
            point(px(r), px(r)),
            px(0.0),
            false,
            true,
            point(px(cx + r), px(cy)),
        );
        builder.close();
    }
    builder
        .build()
        .map_err(|error| PainterError::new(format!("cannot build circle path: {error}")))
}

/// Builds an open polyline, optionally dashed.
pub(crate) fn build_polyline(
    points: &[(f64, f64)],
    width: f64,
    dash: Option<&[f64]>,
    offset_x: f32,
    offset_y: f32,
) -> Result<GpuiPath, PainterError> {
    let mut builder = PathBuilder::stroke(px(width.max(0.0) as f32));
    if let Some(dash) = dash {
        let pattern: Vec<Pixels> = dash.iter().map(|value| px(*value as f32)).collect();
        if !pattern.is_empty() {
            builder = builder.dash_array(&pattern);
        }
    }
    for (index, (x, y)) in points.iter().enumerate() {
        let x = offset_x + *x as f32;
        let y = offset_y + *y as f32;
        if index == 0 {
            builder.move_to(point(px(x), px(y)));
        } else {
            builder.line_to(point(px(x), px(y)));
        }
    }
    builder
        .build()
        .map_err(|error| PainterError::new(format!("cannot build polyline: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_absolute_and_relative_lines() {
        let segments = parse("M10 20L30 40Z").expect("parse");
        assert_eq!(
            segments,
            vec![
                Segment::MoveTo { x: 10.0, y: 20.0 },
                Segment::LineTo { x: 30.0, y: 40.0 },
                Segment::Close,
            ]
        );

        let segments = parse("m10 20l5 5").expect("parse");
        assert_eq!(
            segments,
            vec![
                Segment::MoveTo { x: 10.0, y: 20.0 },
                Segment::LineTo { x: 15.0, y: 25.0 },
            ]
        );
    }

    #[test]
    fn reflects_smooth_cubic_control_points() {
        let segments = parse("M0 0C0 10 10 10 10 0S20 -10 20 0").expect("parse");
        assert_eq!(
            segments[2],
            Segment::CubicTo {
                c1x: 10.0,
                c1y: -10.0,
                c2x: 20.0,
                c2y: -10.0,
                x: 20.0,
                y: 0.0,
            }
        );
    }

    #[test]
    fn converts_quadratic_to_cubic() {
        let segments = parse("M0 0Q10 10 20 0").expect("parse");
        let Segment::CubicTo {
            c1x,
            c1y,
            c2x,
            c2y,
            x,
            y,
        } = segments[1]
        else {
            panic!("expected a cubic, got {:?}", segments[1]);
        };
        let close = |left: f64, right: f64| (left - right).abs() < 1e-12;
        assert!(close(c1x, 20.0 / 3.0), "c1x = {c1x}");
        assert!(close(c1y, 20.0 / 3.0), "c1y = {c1y}");
        assert!(close(c2x, 40.0 / 3.0), "c2x = {c2x}");
        assert!(close(c2y, 20.0 / 3.0), "c2y = {c2y}");
        assert_eq!((x, y), (20.0, 0.0));
    }

    #[test]
    fn resolves_horizontal_and_vertical_lines() {
        let segments = parse("M10 20H40V50h5v5").expect("parse");
        assert_eq!(
            segments,
            vec![
                Segment::MoveTo { x: 10.0, y: 20.0 },
                Segment::LineTo { x: 40.0, y: 20.0 },
                Segment::LineTo { x: 40.0, y: 50.0 },
                Segment::LineTo { x: 45.0, y: 50.0 },
                Segment::LineTo { x: 45.0, y: 55.0 },
            ]
        );
    }

    #[test]
    fn reflects_smooth_quadratic_control_points() {
        let segments = parse("M0 0Q10 10 20 0T40 0").expect("parse");
        let Segment::CubicTo {
            c1x,
            c1y,
            c2x,
            c2y,
            x,
            y,
        } = segments[2]
        else {
            panic!("expected a cubic, got {:?}", segments[2]);
        };
        let close = |left: f64, right: f64| (left - right).abs() < 1e-12;
        assert!(close(c1x, 80.0 / 3.0), "c1x = {c1x}");
        assert!(close(c1y, -20.0 / 3.0), "c1y = {c1y}");
        assert!(close(c2x, 100.0 / 3.0), "c2x = {c2x}");
        assert!(close(c2y, -20.0 / 3.0), "c2y = {c2y}");
        assert_eq!((x, y), (40.0, 0.0));
    }

    #[test]
    fn close_resets_the_current_point_and_controls() {
        let segments = parse("M10 10L20 20Zl5 5").expect("parse");
        assert_eq!(
            segments,
            vec![
                Segment::MoveTo { x: 10.0, y: 10.0 },
                Segment::LineTo { x: 20.0, y: 20.0 },
                Segment::Close,
                Segment::LineTo { x: 15.0, y: 15.0 },
            ]
        );

        // A smooth quadratic after `Z` has no previous control point, so the
        // reflection falls back to the current point.
        let segments = parse("M0 0Q10 10 20 0ZT40 0").expect("parse");
        let Segment::CubicTo { c1x, c1y, .. } = segments[3] else {
            panic!("expected a cubic, got {:?}", segments[3]);
        };
        assert_eq!((c1x, c1y), (0.0, 0.0));
    }

    #[test]
    fn keeps_elliptical_arcs() {
        let segments = parse("M0 0A10 10 0 0 1 20 0").expect("parse");
        assert!(matches!(
            segments[1],
            Segment::ArcTo {
                rx: 10.0,
                ry: 10.0,
                sweep: true,
                ..
            }
        ));
    }

    #[test]
    fn zero_radius_arc_becomes_a_line() {
        let segments = parse("M0 0A0 10 0 0 1 20 0").expect("parse");
        assert_eq!(segments[1], Segment::LineTo { x: 20.0, y: 0.0 });
    }

    #[test]
    fn builds_fill_and_stroke_paths() {
        build_fill("M0 0L10 10Z").expect("fill");
        build_stroke_with_transform(
            "M0 0L10 10",
            2.0,
            Some(&[4.0, 2.0]),
            Some("round"),
            Some("round"),
            None,
        )
        .expect("stroke");
    }

    #[test]
    fn every_fixture_path_parses_and_builds() {
        use echan_model::{OperationControl, ResourceLimits, Theme};
        use echan_render::{SceneCommand, Viewport};

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut checked = 0;
        for dir in ["fixtures/p0", "fixtures/p1"] {
            let entries = match std::fs::read_dir(root.join(dir)) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries {
                let path = entry.expect("dir entry").path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json")
                    || path.file_name().and_then(|name| name.to_str()) == Some("manifest.json")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("read fixture");
                let parsed = echan_core::parse_option(
                    &text,
                    &ResourceLimits::default(),
                    &OperationControl::default(),
                )
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
                let laid = echan_render::layout(
                    &parsed.option,
                    &Theme::light(),
                    Viewport::new(800.0, 500.0),
                );
                for command in &laid.scene.commands {
                    match command {
                        SceneCommand::Path {
                            d,
                            stroke,
                            stroke_width,
                            stroke_dash,
                            ..
                        }
                        | SceneCommand::PathStroke {
                            d,
                            stroke,
                            stroke_width,
                            stroke_dash,
                            ..
                        } => {
                            parse(d).unwrap_or_else(|error| {
                                panic!("{}: {error} in {d}", path.display())
                            });
                            build_fill(d).unwrap_or_else(|error| {
                                panic!("{}: {error} in {d}", path.display())
                            });
                            if stroke.is_some() {
                                build_stroke_with_transform(
                                    d,
                                    *stroke_width,
                                    stroke_dash.as_deref(),
                                    None,
                                    None,
                                    None,
                                )
                                .unwrap_or_else(|error| {
                                    panic!("{}: {error} in {d}", path.display())
                                });
                            }
                        }
                        SceneCommand::PathStyled { d, .. }
                        | SceneCommand::GradientPath { d, .. }
                        | SceneCommand::RadialGradientPath { d, .. } => {
                            parse(d).unwrap_or_else(|error| {
                                panic!("{}: {error} in {d}", path.display())
                            });
                        }
                        _ => {}
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no scene commands checked");
    }
}
