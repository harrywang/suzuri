// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Scales, Cartesian layout, `ChartScene`, and the SVG and raster painters.
//!
//! Layout is painter-independent: category/value/log scales, grid and axis
//! layout, title/legend, and series geometry all feed a [`ChartScene`]. The SVG
//! painter is the canonical vector output; the raster module renders that SVG to
//! PNG/JPEG deterministically. The GPUI painter lives in `echan-gpu`.

pub mod gauge;
pub mod heatmap;
pub mod layout;
pub mod matrix;
pub mod painter;
pub mod parallel;
pub mod pie;
pub mod radar;
pub mod raster;
pub mod scale;
pub mod scene;
pub mod sunburst;
pub mod visual_map;

pub use layout::{LayoutResult, layout, layout_with_measurer, parse_color};
pub use painter::{BundledTextMeasurer, ChartPainter, PainterError, SvgPainter, TextMeasurer};
pub use raster::{RasterOptions, rasterize_jpeg, rasterize_png};
pub use scale::{CategoryScale, LinearScale};
pub use scene::{
    Anchor, ChartScene, LinearGradient, RadialGradient, SceneCommand, Shadow, TextBaseline,
    Viewport,
};
