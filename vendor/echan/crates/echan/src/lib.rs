// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Public facade: `Renderer::render(RenderRequest) -> RenderOutput`.
//!
//! The facade stays thin: ingestion and validation live in `echan-core`, layout
//! and painting in `echan-render`. Every request carries its own operation
//! control, so there is no process-global state (GPUI embedding rule).

use std::fmt;

use echan_core::parse_option;
use echan_render::layout;

pub use echan_core::Capability;
pub use echan_model::{
    Diagnostic, OperationControl, OperationError, ResourceLimits, Severity, Theme,
};
pub use echan_render::{
    ChartPainter, ChartScene, PainterError, RasterOptions, SvgPainter, Viewport, rasterize_jpeg,
    rasterize_png,
};

/// Machine-readable admission registry (`capabilities --json`).
pub fn capabilities() -> &'static [Capability] {
    echan_core::CAPABILITIES
}

/// Output backend of one render operation.
///
/// `Svg` is the canonical vector document; `Png` and `Jpeg` rasterize that same
/// document, so a raster image can never disagree with the vector geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderTarget {
    #[default]
    Svg,
    Png,
    Jpeg,
}

impl RenderTarget {
    /// File extension the CLI derives from the target.
    pub fn extension(self) -> &'static str {
        match self {
            RenderTarget::Svg => "svg",
            RenderTarget::Png => "png",
            RenderTarget::Jpeg => "jpg",
        }
    }
}

/// One render operation.
#[derive(Debug, Clone)]
pub struct RenderRequest<'a> {
    /// ECharts option document as strict JSON.
    pub option_json: &'a str,
    pub viewport: Viewport,
    pub control: OperationControl,
    pub target: RenderTarget,
    /// Device pixel ratio for raster targets; ignored for SVG.
    pub scale: f64,
}

impl<'a> RenderRequest<'a> {
    pub fn new(option_json: &'a str) -> Self {
        Self {
            option_json,
            viewport: Viewport::default(),
            control: OperationControl::default(),
            target: RenderTarget::Svg,
            scale: 1.0,
        }
    }

    pub fn with_viewport(mut self, viewport: Viewport) -> Self {
        self.viewport = viewport;
        self
    }

    pub fn with_control(mut self, control: OperationControl) -> Self {
        self.control = control;
        self
    }

    pub fn with_target(mut self, target: RenderTarget) -> Self {
        self.target = target;
        self
    }

    pub fn with_scale(mut self, scale: f64) -> Self {
        self.scale = scale;
        self
    }
}

/// A rendered document plus everything the user must be told about it.
#[derive(Debug, Clone)]
pub struct RenderOutput {
    /// Encoded payload: UTF-8 SVG, PNG, or JPEG bytes.
    pub data: Vec<u8>,
    pub target: RenderTarget,
    pub diagnostics: Vec<Diagnostic>,
}

impl RenderOutput {
    /// The SVG document, when the request targeted SVG.
    pub fn svg(&self) -> Option<&str> {
        (self.target == RenderTarget::Svg)
            .then(|| std::str::from_utf8(&self.data).ok())
            .flatten()
    }
}

/// Fatal outcome of one operation.
#[derive(Debug, Clone)]
pub enum RenderError {
    /// The document cannot be rendered as requested.
    Invalid(Diagnostic),
    /// Deadline exceeded or operation cancelled.
    Operation(OperationError),
    /// The painter failed to serialize the scene.
    Painter(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::Invalid(diagnostic) => write!(f, "{diagnostic}"),
            RenderError::Operation(OperationError::DeadlineExceeded) => {
                f.write_str("render deadline exceeded")
            }
            RenderError::Operation(OperationError::Cancelled) => f.write_str("render cancelled"),
            RenderError::Painter(message) => write!(f, "painter error: {message}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Owns the operation defaults (theme, limits).
#[derive(Debug, Clone)]
pub struct Renderer {
    theme: Theme,
    limits: ResourceLimits,
}

impl Renderer {
    pub fn new(theme: Theme) -> Self {
        Self {
            theme,
            limits: ResourceLimits::default(),
        }
    }

    pub fn with_limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Validate a document and return its diagnostics without laying it out.
    pub fn lint(
        &self,
        option_json: &str,
        control: &OperationControl,
    ) -> Result<Vec<Diagnostic>, RenderError> {
        let parsed = parse_option(option_json, &self.limits, control).map_err(|diagnostic| {
            match control_error(control) {
                Some(error) => RenderError::Operation(error),
                None => RenderError::Invalid(diagnostic),
            }
        })?;
        Ok(parsed.diagnostics)
    }

    pub fn render(&self, request: &RenderRequest<'_>) -> Result<RenderOutput, RenderError> {
        if let Err(error) = request.control.check() {
            return Err(RenderError::Operation(error));
        }

        let parsed = parse_option(request.option_json, &self.limits, &request.control)
            .map_err(RenderError::Invalid)?;

        let laid_out = layout(&parsed.option, &self.theme, request.viewport);
        if let Some(error) = first_error(&laid_out.diagnostics) {
            return Err(RenderError::Invalid(error));
        }

        let svg = SvgPainter
            .paint(&laid_out.scene)
            .map_err(|error| RenderError::Painter(error.to_string()))?;
        let data = match request.target {
            RenderTarget::Svg => svg.into_bytes(),
            RenderTarget::Png => rasterize_png(
                &svg,
                RasterOptions {
                    scale: request.scale,
                    ..RasterOptions::default()
                },
            )
            .map_err(|error| RenderError::Painter(error.to_string()))?,
            RenderTarget::Jpeg => rasterize_jpeg(
                &svg,
                RasterOptions {
                    scale: request.scale,
                    ..RasterOptions::default()
                },
                [255, 255, 255],
            )
            .map_err(|error| RenderError::Painter(error.to_string()))?,
        };

        let mut diagnostics = parsed.diagnostics;
        diagnostics.extend(laid_out.diagnostics);

        Ok(RenderOutput {
            data,
            target: request.target,
            diagnostics,
        })
    }
}

fn control_error(control: &OperationControl) -> Option<OperationError> {
    control.check().err()
}

fn first_error(diagnostics: &[Diagnostic]) -> Option<Diagnostic> {
    diagnostics
        .iter()
        .find(|diagnostic| diagnostic.severity == Severity::Error)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renderer() -> Renderer {
        Renderer::new(Theme::deck_dark())
    }

    #[test]
    fn renders_a_valid_option_to_svg() {
        let output = renderer()
            .render(
                &RenderRequest::new(r#"{"series":[{"type":"line","data":[1,2,3]}]}"#)
                    .with_viewport(Viewport::new(400.0, 300.0)),
            )
            .expect("valid option must render");
        let svg = output.svg().expect("an SVG target yields an SVG document");
        assert!(svg.starts_with("<svg"));
        assert!(svg.contains("viewBox=\"0 0 400 300\""));
        assert!(svg.contains("<path"));
        assert!(
            output
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity != Severity::Error)
        );
    }

    #[test]
    fn rejects_invalid_json() {
        let error = renderer()
            .render(&RenderRequest::new("{not json}"))
            .expect_err("invalid JSON must fail");
        match error {
            RenderError::Invalid(diagnostic) => assert_eq!(diagnostic.code, "invalid-json"),
            other => panic!("expected a rejected document, got {other}"),
        }
    }

    #[test]
    fn double_render_is_byte_identical() {
        let request = RenderRequest::new(r#"{"series":[{"type":"bar","data":[3,1,2]}]}"#);
        let first = renderer().render(&request).expect("first render");
        let second = renderer().render(&request).expect("second render");
        assert_eq!(first.data, second.data);
    }

    #[test]
    fn lint_does_not_lay_out() {
        let diagnostics = renderer()
            .lint(
                r#"{"series":[{"type":"line","data":[1]}]}"#,
                &OperationControl::default(),
            )
            .expect("valid option must lint");
        assert!(diagnostics.iter().all(|d| d.severity != Severity::Error));
    }

    #[test]
    fn renders_png_and_jpeg_targets() {
        let request = RenderRequest::new(r#"{"series":[{"type":"line","data":[1,2,3]}]}"#)
            .with_viewport(Viewport::new(120.0, 80.0));
        let png = renderer()
            .render(&request.clone().with_target(RenderTarget::Png))
            .expect("PNG render");
        assert_eq!(png.target, RenderTarget::Png);
        assert_eq!(&png.data[..8], b"\x89PNG\r\n\x1a\n");
        assert!(png.svg().is_none());

        let jpeg = renderer()
            .render(&request.with_target(RenderTarget::Jpeg))
            .expect("JPEG render");
        assert_eq!(&jpeg.data[..2], b"\xff\xd8");
    }

    #[test]
    fn raster_scale_multiplies_the_pixel_grid() {
        let request = RenderRequest::new(r#"{"series":[{"type":"line","data":[1,2,3]}]}"#)
            .with_viewport(Viewport::new(100.0, 50.0))
            .with_target(RenderTarget::Png);
        let bytes = renderer()
            .render(&request.clone().with_scale(2.0))
            .expect("scaled PNG")
            .data;
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((width, height), (200, 100));
    }

    #[test]
    fn capabilities_are_registered() {
        assert!(capabilities().iter().any(|c| c.feature == "output.svg"));
    }
}
