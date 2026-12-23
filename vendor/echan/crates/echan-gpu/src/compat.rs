// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! GPUI API shims for the two sources echan must compile against.
//!
//! The default build uses crates.io `gpui 0.2.2`. Suzuri's working copy
//! rewrites the vendored workspace to its own `gpui` source: `0.3.0` from git
//! since Suzuri 0.9, and previously an in-tree path crate with the same shape.
//! That source's `Path`, stroke options, and shaped-line paint call differ.
//! The `suzuri-gpui` feature selects those shapes; it never changes GPUI
//! itself.
//!
//! The default configuration is covered by the echan workspace tests and clippy.
//! The host configuration is covered by the Suzuri working-copy probe
//! (`cargo check -p echarts_gpui_probe`), not by an echan CI job. The feature is
//! not meant to be enabled through `--all-features`: without the host's GPUI
//! source it resolves crates.io `gpui`, where the host's `Path`,
//! stroke-option, and `paint` shapes do not exist.

#[cfg(not(feature = "suzuri-gpui"))]
pub(crate) type GpuiPath = gpui::Path<gpui::Pixels>;
#[cfg(feature = "suzuri-gpui")]
pub(crate) type GpuiPath = gpui::Path;

#[cfg(feature = "suzuri-gpui")]
pub(crate) use gpui::{LineCap, LineJoin, StrokeOptions};
#[cfg(not(feature = "suzuri-gpui"))]
pub(crate) use lyon_tessellation::{LineCap, LineJoin, StrokeOptions};

/// Builds stroke options for the active GPUI source.
#[cfg(not(feature = "suzuri-gpui"))]
pub(crate) fn stroke_options(
    width: f32,
    cap: Option<LineCap>,
    join: Option<LineJoin>,
) -> StrokeOptions {
    let mut options = StrokeOptions::DEFAULT.with_line_width(width);
    if let Some(cap) = cap {
        options.start_cap = cap;
        options.end_cap = cap;
    }
    if let Some(join) = join {
        options.line_join = join;
    }
    options
}

/// Builds stroke options for the active GPUI source.
#[cfg(feature = "suzuri-gpui")]
pub(crate) fn stroke_options(
    width: f32,
    cap: Option<LineCap>,
    join: Option<LineJoin>,
) -> StrokeOptions {
    let mut options = StrokeOptions {
        line_width: width,
        ..Default::default()
    };
    if let Some(cap) = cap {
        options.line_cap = cap;
    }
    if let Some(join) = join {
        options.line_join = join;
    }
    options
}

/// Paints a shaped line with the active GPUI source's argument list.
#[cfg(not(feature = "suzuri-gpui"))]
pub(crate) fn paint_line(
    line: &gpui::ShapedLine,
    origin: gpui::Point<gpui::Pixels>,
    line_height: gpui::Pixels,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Result<(), String> {
    line.paint(origin, line_height, window, cx)
        .map_err(|error| error.to_string())
}

/// Paints a shaped line with the active GPUI source's argument list.
#[cfg(feature = "suzuri-gpui")]
pub(crate) fn paint_line(
    line: &gpui::ShapedLine,
    origin: gpui::Point<gpui::Pixels>,
    line_height: gpui::Pixels,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Result<(), String> {
    line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx)
        .map_err(|error| error.to_string())
}
