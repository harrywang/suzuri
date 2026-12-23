// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Touchstone `.sNp` ingestion: header, data rows, and the entry point used by
//! the block loader.
//!
//! The Lua filter (`../mars-doc/md2slides/lua/echarts.lua`) is the semantic
//! reference; formulas and mode grammar are recorded in
//! `docs/alignment/mars-doc-echarts-filter.md` §4.

pub mod build;
pub mod data;
pub mod header;
pub mod modes;
pub mod series;
pub mod stability;

pub(crate) use series::format_g;

use std::path::Path;

use echan_model::{Diagnostic, Severity};

pub use build::{Generated, build};
pub use data::{Row, to_mag_ang, to_re_im};
pub use header::{DataFormat, FreqUnit, Header, Param};
pub use modes::{Mode, ModeGroup, ModeKind, Plane, parse_mode, resolve_modes};
pub use series::series_points;
pub use stability::{
    CIRCLE_STEPS, Circles, STAB_MARGIN, Stability, arc_points, circles_from_s_matrix,
    from_s_matrix, select, select_frequencies,
};

/// Maximum accepted port count; a larger `.sNp` is rejected rather than
/// allocating an unbounded row.
pub const MAX_PORTS: usize = 16;

/// One parsed Touchstone file.
#[derive(Debug, Clone)]
pub struct Touchstone {
    pub ports: usize,
    pub header: Header,
    pub rows: Vec<Row>,
    /// Non-fatal notes: truncated tail, skipped non-finite rows.
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses a Touchstone file whose extension already gave `ports`.
///
/// `ports` is validated here (`1..=MAX_PORTS`) so the loader cannot allocate an
/// absurd row; the file text is otherwise trusted to be UTF-8.
pub fn parse_touchstone(text: &str, ports: usize) -> Result<Touchstone, Vec<Diagnostic>> {
    if !(1..=MAX_PORTS).contains(&ports) {
        return Err(vec![Diagnostic::new(
            "source.touchstone-ports",
            Severity::Error,
            "touchstone",
            format!("unsupported port count {ports}: expected 1 to {MAX_PORTS}"),
        )]);
    }
    let header = header::parse_header(text);
    let (rows, diagnostics) = data::parse_rows(text, &header, ports)?;
    Ok(Touchstone {
        ports,
        header,
        rows,
        diagnostics,
    })
}

/// Reads the port count from a `.sNp` extension (`foo.S2P` → `2`).
pub fn snp_ports(path: &Path) -> Option<usize> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let digits = extension.strip_prefix('s')?.strip_suffix('p')?;
    let ports = digits.parse::<usize>().ok()?;
    (1..=MAX_PORTS).contains(&ports).then_some(ports)
}

#[cfg(test)]
mod tests {
    use super::{MAX_PORTS, parse_touchstone, snp_ports};
    use crate::touchstone::header::{DataFormat, FreqUnit};
    use std::path::Path;

    #[test]
    fn parses_header_and_rows() {
        let text = "# MHz S RI R 50\n1.0 0.5 0.25\n2.0 0.6 0.3\n";
        let touchstone = parse_touchstone(text, 1).expect("touchstone");
        assert_eq!(touchstone.ports, 1);
        assert_eq!(touchstone.header.freq_unit, FreqUnit::MHz);
        assert_eq!(touchstone.header.format, DataFormat::Ri);
        assert_eq!(touchstone.rows.len(), 2);
        assert_eq!(touchstone.rows[0].freq_hz, 1e6);
        assert_eq!(touchstone.rows[1].freq_hz, 2e6);
        assert!(touchstone.diagnostics.is_empty());
    }

    #[test]
    fn carries_parser_warnings() {
        let text = "1.0 0.5 0.25\n2.0\n";
        let touchstone = parse_touchstone(text, 1).expect("touchstone");
        assert_eq!(touchstone.rows.len(), 1);
        assert_eq!(touchstone.diagnostics.len(), 1);
        assert_eq!(
            touchstone.diagnostics[0].code,
            "source.touchstone-truncated"
        );
    }

    #[test]
    fn rejects_zero_and_oversized_port_counts() {
        for ports in [0, MAX_PORTS + 1] {
            let error = parse_touchstone("1.0 0.5 0.25\n", ports).expect_err("ports");
            assert_eq!(error[0].code, "source.touchstone-ports");
        }
    }

    #[test]
    fn reads_ports_from_the_extension() {
        assert_eq!(snp_ports(Path::new("amp.s1p")), Some(1));
        assert_eq!(snp_ports(Path::new("amp.S2P")), Some(2));
        assert_eq!(snp_ports(Path::new("amp.s4p")), Some(4));
        assert_eq!(snp_ports(Path::new("amp.json")), None);
        assert_eq!(snp_ports(Path::new("amp.s0p")), None);
        assert_eq!(snp_ports(Path::new("amp.s99p")), None);
    }
}
