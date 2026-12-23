// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! GPUI painter and `EChartsView`.
//!
//! The GPU path is the primary renderer for editor embedding. The CLI raster
//! targets do not use it: headless Linux cannot open a GPUI window, so PNG/JPEG
//! render the canonical SVG instead (`docs/rendering/raster-backend.md`).
//!
//! `GpuPainter` consumes a laid-out [`echan_render::ChartScene`] and paints it
//! with GPUI primitives; it never parses options or re-derives geometry. Layout
//! stays in `echan-render`, so the SVG and GPU outputs share one scene.

mod color;
mod compat;
mod painter;
mod path;
mod text;
mod view;

pub use painter::{GpuPainter, PlannedScene};
pub use view::EChartsView;

#[cfg(test)]
mod tests {
    #[test]
    fn gpui_is_linked() {
        assert_eq!(f32::from(gpui::px(1.0)), 1.0);
    }
}
