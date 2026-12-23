// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Machine-readable admission registry.
//!
//! This is the single structured owner of "what echan admits, and when". The
//! CLI `capabilities --json` command prints it; prose documentation points here.

#[derive(Debug, Clone, Copy)]
pub struct Capability {
    /// Option path or feature name.
    pub feature: &'static str,
    /// `admitted`, `partial`, `diagnostic-only`, or `not-admitted`.
    pub status: &'static str,
    /// Planned phase (`P0`, `P1`, `P2`) or `-`.
    pub phase: &'static str,
}

pub const CAPABILITIES: &[Capability] = &[
    Capability {
        feature: "input.strict-json",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "block.fenced-div",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "source.external-json",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "source.touchstone",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "source.gnuplot",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "source.mdm",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.line",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "series.bar",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "series.bar-category-gap",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.legend.array",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.legend.background",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "series.z",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "series.scatter",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "series.pie",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.radar",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "component.radar",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.gauge",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.heatmap",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.candlestick",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.sunburst",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.parallel",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "series.custom",
        status: "diagnostic-only",
        phase: "P2",
    },
    Capability {
        feature: "axis.value",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "axis.category",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "axis.show",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "axis.log",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "axis.time",
        status: "not-admitted",
        phase: "P1",
    },
    Capability {
        feature: "coordinate.polar",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "coordinate.parallel",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "coordinate.matrix",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "component.matrix",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "axis.angle",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "axis.radius",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "component.grid",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.grid-outer-bounds",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.title",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.legend",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.tooltip",
        status: "partial",
        phase: "P0",
    },
    Capability {
        feature: "component.markLine",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "component.visualMap",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "component.brush",
        status: "partial",
        phase: "P1",
    },
    Capability {
        feature: "component.dataZoom",
        status: "partial",
        phase: "P1",
    },
    Capability {
        feature: "component.dataset",
        status: "admitted",
        phase: "P2",
    },
    Capability {
        feature: "series.encode",
        status: "admitted",
        phase: "P2",
    },
    Capability {
        feature: "axis.splitArea",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "style.areaStyle",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "style.smooth-line",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "series.stack",
        status: "admitted",
        phase: "P1",
    },
    Capability {
        feature: "formatter.string-placeholders",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "formatter.javascript",
        status: "not-admitted",
        phase: "-",
    },
    Capability {
        feature: "output.svg",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "output.png",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "output.jpeg",
        status: "admitted",
        phase: "P0",
    },
    Capability {
        feature: "output.pdf",
        status: "not-admitted",
        phase: "P2",
    },
];
