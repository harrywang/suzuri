// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Source ingestion for `::: {.echarts}` blocks: Pandoc fenced-div grammar,
//! attribute parsing, external option documents, and Touchstone data.
pub mod attributes;
pub mod block;
mod generated;
mod gnu;
pub mod iccap;
pub mod load;
mod palette;
mod scale;
pub mod smith;
pub mod touchstone;

#[cfg(test)]
mod test_support;

pub use attributes::{AttributeError, Attributes};
pub use block::{BlockSpec, ChartBlock, DivScan, parse_fence_info, scan_echarts_divs};
pub use load::{LoadedChart, SourceLimits, load_chart, load_mdm};
pub use smith::SmithBase;
pub use touchstone::{
    DataFormat, FreqUnit, Generated, Header, Mode, ModeGroup, ModeKind, Param, Plane, Row,
    Touchstone, build, parse_mode, parse_touchstone, resolve_modes, snp_ports,
};
