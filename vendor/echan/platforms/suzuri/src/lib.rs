// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Suzuri adapter for the echan ECharts renderer.
//!
//! This crate stays GPUI-free: it turns an option document into the canonical
//! SVG that Suzuri rasterizes with its own `SvgRenderer`. Keeping it free of
//! GPUI means the adapter can be tested and published without the editor.

pub mod block;
pub mod render;

pub use block::{BlockSpec, parse_fence_info};
pub use echan::{Diagnostic, OperationControl, Severity, Theme};
pub use echan_source::{
    Attributes, ChartBlock, DivScan, LoadedChart, SourceLimits, load_chart, scan_echarts_divs,
};
pub use render::{Appearance, BlockError, RenderedBlock, render_block};
