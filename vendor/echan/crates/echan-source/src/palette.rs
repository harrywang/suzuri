// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! The sixteen-series palette shared by the Touchstone and IC-CAP builders.
//!
//! Copied verbatim from the deck filter (`PALETTE` in
//! `../mars-doc/md2slides/lua/echarts.lua`).

/// Sixteen-series palette shared with the deck filter.
pub(crate) const PALETTE: [&str; 16] = [
    "#e8c547", "#5b9bd5", "#ed7d31", "#70ad47", "#c55fa3", "#22d3ee", "#f87171", "#a3e635",
    "#818cf8", "#fb923c", "#34d399", "#e879f9", "#fbbf24", "#60a5fa", "#4ade80", "#f472b6",
];

/// Colour for a zero-based series index, cycling through the palette.
pub(crate) fn color(index: usize) -> &'static str {
    PALETTE[index % PALETTE.len()]
}

#[cfg(test)]
mod tests {
    use super::{PALETTE, color};

    #[test]
    fn the_palette_is_the_deck_sixteen_and_cycles() {
        assert_eq!(PALETTE.len(), 16);
        assert_eq!(color(0), "#e8c547");
        assert_eq!(color(7), "#a3e635");
        assert_eq!(color(16), "#e8c547");
        let unique: std::collections::BTreeSet<_> = PALETTE.iter().collect();
        assert_eq!(unique.len(), 16);
    }
}
