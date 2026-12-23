// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! IC-CAP `.mdm` ingestion.
//!
//! The semantics mirror `mdm_build_config` and its helpers in
//! `../mars-doc/md2slides/lua/echarts.lua` (l. 2865-4160); the header and
//! block parser is `mdm_parse`. Builders emit static ECharts option
//! documents: engineering axis scaling divides the data instead of using a
//! JavaScript formatter, and the histogram's `custom`/`graphic` overlays
//! become `bar`/`line`/`scatter` series.

pub mod build;

pub use build::build;
pub mod expr;
pub mod histogram;
pub mod options;
pub mod parse;
pub mod sparams;
