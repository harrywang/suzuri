// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Device-independent chart scene.
//!
//! Layout emits this structure; painters consume it. Nothing here knows which
//! painter will render the scene, and painters never re-derive geometry.

/// Output viewport in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
}

impl Viewport {
    pub fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 600.0,
            height: 400.0,
        }
    }
}

/// Horizontal text anchoring, matching the SVG `text-anchor` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Anchor {
    #[default]
    Start,
    Middle,
    End,
}

impl Anchor {
    pub fn as_svg(self) -> &'static str {
        match self {
            Anchor::Start => "start",
            Anchor::Middle => "middle",
            Anchor::End => "end",
        }
    }
}

/// Vertical text anchoring, matching the SVG `dominant-baseline` values.
///
/// ECharts positions text by its visual centre (`dominant-baseline: central`),
/// so layout normally emits [`TextBaseline::Central`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextBaseline {
    #[default]
    Alphabetic,
    Central,
    Top,
    Bottom,
}

impl TextBaseline {
    pub fn as_svg(self) -> &'static str {
        match self {
            TextBaseline::Alphabetic => "auto",
            TextBaseline::Central => "central",
            TextBaseline::Top => "text-before-edge",
            TextBaseline::Bottom => "text-after-edge",
        }
    }
}

/// A zrender drop shadow, split into a paint colour and opacity the way
/// zrender's SVG writer normalizes `shadowColor` (`svg/helper.ts#normalizeColor`).
#[derive(Debug, Clone, PartialEq)]
pub struct Shadow {
    /// `flood-color`, e.g. `rgb(0,0,0)`.
    pub color: String,
    /// `flood-opacity`.
    pub opacity: f64,
    /// `shadowBlur`; the SVG writer emits `stdDeviation = blur / 2`.
    pub blur: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

/// A zrender linear gradient, resolved against the painted shape's bounding box
/// (`gradientUnits="objectBoundingBox"`). Coordinates are fractions of the
/// shape box, exactly like `new LinearGradient(x1, y1, x2, y2, stops)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    /// `(offset in 0..=1, colour)` pairs in stop order.
    pub stops: Vec<(f64, String)>,
}

/// A zrender radial gradient (`{ type: 'radial', x, y, r, colorStops }`).
///
/// Like the linear form it uses `objectBoundingBox` units; the colour stops keep
/// their own opacity so an `rgba()` stop becomes `stop-color` + `stop-opacity`
/// (`svg/graphic.ts#createRadialGradient`).
#[derive(Debug, Clone, PartialEq)]
pub struct RadialGradient {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    /// `(offset in 0..=1, opaque colour, stop opacity)` triples in stop order.
    pub stops: Vec<(f64, String, f64)>,
}

/// One painter-independent draw command.
///
/// Opacity is kept separate from the colour so layout never has to synthesize
/// `rgba()` strings (the deck uses `areaStyle.opacity` heavily).
#[derive(Debug, Clone, PartialEq)]
pub enum SceneCommand {
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        /// Corner radius; `0` emits a plain rectangle.
        rx: f64,
        fill: Option<String>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        stroke_width: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
        fill: Option<String>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        stroke_width: f64,
    },
    Path {
        d: String,
        fill: Option<String>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        stroke_width: f64,
        /// `stroke-dasharray` pattern in CSS pixels, e.g. `[4, 2]`.
        stroke_dash: Option<Vec<f64>>,
    },
    /// A path with zrender stroke modifiers (`stroke-opacity`,
    /// `stroke-linecap`, `stroke-linejoin`).
    ///
    /// Radar split lines, indicator axes, and series polylines carry a rounded
    /// join/cap and an alpha-bearing stroke; keeping this separate from
    /// [`SceneCommand::Path`] avoids churning every existing call site.
    PathStroke {
        d: String,
        fill: Option<String>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        stroke_width: f64,
        stroke_dash: Option<Vec<f64>>,
        stroke_opacity: Option<f64>,
        /// `butt`, `round`, or `square`.
        stroke_linecap: Option<String>,
        /// `miter`, `round`, or `bevel`.
        stroke_linejoin: Option<String>,
    },
    /// A path with an optional affine transform and drop shadow.
    ///
    /// Gauge pointers rotate a local path around the gauge centre and
    /// `path://` icons are baked into world coordinates; keeping this separate
    /// from [`SceneCommand::Path`] avoids churning every existing call site.
    PathStyled {
        d: String,
        fill: Option<String>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        stroke_width: f64,
        stroke_dash: Option<Vec<f64>>,
        /// `[a, b, c, d, e, f]` in SVG `matrix(...)` order.
        transform: Option<[f64; 6]>,
        shadow: Option<Shadow>,
    },
    /// A circle with an optional drop shadow (gauge anchors).
    CircleStyled {
        cx: f64,
        cy: f64,
        r: f64,
        fill: Option<String>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        stroke_width: f64,
        shadow: Option<Shadow>,
    },
    /// A path filled with a linear gradient (the visualMap controller bar).
    GradientPath {
        d: String,
        gradient: LinearGradient,
        fill_opacity: Option<f64>,
    },
    /// A path filled with a radial gradient (radar `areaStyle`).
    RadialGradientPath {
        d: String,
        gradient: RadialGradient,
        fill_opacity: Option<f64>,
    },
    /// An open polyline, used by ECharts' pie label guides (zrender renders
    /// those as `<polyline>`, not `<path>`).
    Polyline {
        points: Vec<(f64, f64)>,
        stroke: Option<String>,
        stroke_width: f64,
        stroke_dash: Option<Vec<f64>>,
    },
    Text {
        x: f64,
        y: f64,
        text: String,
        fill: String,
        fill_opacity: Option<f64>,
        /// Text outline (`stroke`/`paint-order`) used by ECharts' contrast
        /// labels on symbols and by axis labels with a halo.
        stroke: Option<String>,
        stroke_width: f64,
        stroke_opacity: Option<f64>,
        font_size: f64,
        /// `font-weight`: zrender defaults `title.textStyle.fontWeight` to
        /// `bold` (`component/title/install.ts`), other runs stay `None`.
        font_weight: Option<String>,
        anchor: Anchor,
        baseline: TextBaseline,
        /// Clockwise rotation around `(x, y)` in degrees.
        rotate: f64,
    },
}

impl SceneCommand {
    /// A plain text run: no outline, no opacity, no rotation.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        x: f64,
        y: f64,
        text: impl Into<String>,
        fill: impl Into<String>,
        font_size: f64,
        anchor: Anchor,
        baseline: TextBaseline,
        rotate: f64,
    ) -> Self {
        SceneCommand::Text {
            x,
            y,
            text: text.into(),
            fill: fill.into(),
            fill_opacity: None,
            stroke: None,
            stroke_width: 0.0,
            stroke_opacity: None,
            font_size,
            font_weight: None,
            anchor,
            baseline,
            rotate,
        }
    }

    /// Set the `font-weight` of a text run (builder form).
    pub fn with_font_weight(mut self, font_weight: impl Into<String>) -> Self {
        if let SceneCommand::Text {
            font_weight: weight,
            ..
        } = &mut self
        {
            *weight = Some(font_weight.into());
        }
        self
    }
}

/// A fully laid out chart, ready for any painter.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartScene {
    pub viewport: Viewport,
    /// Canvas background; `None` keeps the output transparent.
    pub background: Option<String>,
    pub commands: Vec<SceneCommand>,
}

impl ChartScene {
    pub fn new(viewport: Viewport) -> Self {
        Self {
            viewport,
            background: None,
            commands: Vec::new(),
        }
    }

    /// Append a command and return `self`, for concise layout code.
    pub fn with(mut self, command: SceneCommand) -> Self {
        self.commands.push(command);
        self
    }

    pub fn push(&mut self, command: SceneCommand) {
        self.commands.push(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_viewport_is_600x400() {
        assert_eq!(Viewport::default(), Viewport::new(600.0, 400.0));
    }

    #[test]
    fn new_scene_is_empty() {
        let scene = ChartScene::new(Viewport::new(320.0, 200.0));
        assert!(scene.commands.is_empty());
        assert!(scene.background.is_none());
    }
}
