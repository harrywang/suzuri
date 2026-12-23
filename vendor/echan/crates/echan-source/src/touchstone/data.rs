// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Touchstone data rows: token collection, row chunking, v1 2-port reordering,
//! and S-parameter pair conversion.
//!
//! Mirrors `snp_parse_data`, `snp_reorder_s2p_rows`, `snp_to_re_im`, and
//! `snp_to_mag_ang` in `../mars-doc/md2slides/lua/echarts.lua` (l. 307-428),
//! with two deliberate differences: v2 files are not reordered, and malformed
//! rows surface a diagnostic instead of shifting the following rows.

use echan_model::{Diagnostic, Severity};

use super::header::{DataFormat, Header};

/// One frequency point with its raw pairs in row-major order
/// (`S11a,S11b,S12a,S12b,…`).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Frequency in Hz.
    pub freq_hz: f64,
    /// `2·N²` raw pair values.
    pub pairs: Vec<f64>,
}

/// Parses every complete row of `text`.
///
/// `text` is the whole file. Tokens are collected from non-comment lines and
/// chunked into `1 + 2·N²` values; a truncated tail, a non-finite value, or a
/// v1 2-port reorder produce warnings, never a shifted row.
pub(crate) fn parse_rows(
    text: &str,
    header: &Header,
    ports: usize,
) -> Result<(Vec<Row>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let values_per_row = 1 + 2 * ports * ports;
    let mut values = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        let Some(first) = trimmed.chars().next() else {
            continue;
        };
        if matches!(first, '!' | '#' | '[') {
            continue;
        }
        for token in trimmed.split_whitespace() {
            let token = token.split('!').next().unwrap_or_default();
            if let Ok(value) = token.parse::<f64>() {
                values.push(value);
            }
        }
    }

    let mut warnings = Vec::new();
    let mut rows = Vec::new();

    for chunk in values.chunks_exact(values_per_row) {
        let freq_hz = chunk[0] * header.freq_unit.scale();
        let mut pairs = chunk[1..].to_vec();
        // The Lua filter reorders every 2-port row as v1 (S11,S21,S12,S22).
        // Touchstone v2 is already row-major, so reordering it would swap S12
        // and S21 silently.
        if ports == 2 && header.version_major < 2 {
            pairs = vec![
                pairs[0], pairs[1], pairs[4], pairs[5], pairs[2], pairs[3], pairs[6], pairs[7],
            ];
        }
        if !freq_hz.is_finite() || pairs.iter().any(|value| !value.is_finite()) {
            warnings.push(warning(
                "source.touchstone-non-finite",
                format!(
                    "skipped the row at {} Hz: it contains a non-finite value",
                    chunk[0]
                ),
            ));
            continue;
        }
        rows.push(Row { freq_hz, pairs });
    }

    let remainder = values.len() % values_per_row;
    if remainder != 0 {
        warnings.push(warning(
            "source.touchstone-truncated",
            format!(
                "ignored the last {remainder} value(s): a row needs {values_per_row} \
                 (1 frequency + 2·{ports}² pairs)"
            ),
        ));
    }

    if rows.is_empty() {
        return Err(vec![Diagnostic::new(
            "source.touchstone-empty",
            Severity::Error,
            "touchstone",
            format!("no complete data row: expected {values_per_row} values per frequency"),
        )]);
    }

    Ok((rows, warnings))
}

/// Converts one stored pair to its real and imaginary parts.
pub fn to_re_im(v1: f64, v2: f64, format: DataFormat) -> (f64, f64) {
    match format {
        DataFormat::Ri => (v1, v2),
        DataFormat::Db => {
            let magnitude = 10f64.powf(v1 / 20.0);
            let angle = v2.to_radians();
            (magnitude * angle.cos(), magnitude * angle.sin())
        }
        DataFormat::Ma => {
            let angle = v2.to_radians();
            (v1 * angle.cos(), v1 * angle.sin())
        }
    }
}

/// Converts one stored pair to a linear magnitude and an angle in degrees.
pub fn to_mag_ang(v1: f64, v2: f64, format: DataFormat) -> (f64, f64) {
    match format {
        DataFormat::Ma => (v1, v2),
        DataFormat::Db => (10f64.powf(v1 / 20.0), v2),
        DataFormat::Ri => (v1.hypot(v2), v2.atan2(v1).to_degrees()),
    }
}

fn warning(code: &str, message: String) -> Diagnostic {
    Diagnostic::new(code, Severity::Warning, "touchstone", message)
}

#[cfg(test)]
mod tests {
    use super::{Row, parse_rows, to_mag_ang, to_re_im};
    use crate::touchstone::header::{DataFormat, FreqUnit, Header};

    fn header(freq_unit: FreqUnit, format: DataFormat, version_major: u8) -> Header {
        Header {
            freq_unit,
            format,
            version_major,
            ..Header::default()
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-7,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn s2p_v1_rows_are_reordered_to_s11_s12_s21_s22() {
        let text = "1.0 11 12 21 22 31 32 41 42\n";
        let (rows, warnings) = parse_rows(text, &Header::default(), 2).expect("rows");
        assert!(warnings.is_empty());
        assert_eq!(
            rows,
            vec![Row {
                freq_hz: 1e9,
                pairs: vec![11.0, 12.0, 31.0, 32.0, 21.0, 22.0, 41.0, 42.0],
            }]
        );
    }

    #[test]
    fn s2p_v2_rows_keep_their_row_major_order() {
        let text = "[Version] 2.0\n# GHZ S RI R 50\n1.0 11 12 21 22 31 32 41 42\n";
        let (rows, _) =
            parse_rows(text, &header(FreqUnit::GHz, DataFormat::Ri, 2), 2).expect("rows");
        assert_eq!(
            rows[0].pairs,
            vec![11.0, 12.0, 21.0, 22.0, 31.0, 32.0, 41.0, 42.0]
        );
    }

    #[test]
    fn frequency_units_are_scaled_to_hz() {
        for (unit, scale) in [
            (FreqUnit::Hz, 1.0),
            (FreqUnit::KHz, 1e3),
            (FreqUnit::MHz, 1e6),
            (FreqUnit::GHz, 1e9),
        ] {
            let (rows, _) =
                parse_rows("2.5 1 0\n", &header(unit, DataFormat::Ma, 1), 1).expect("rows");
            assert_close(rows[0].freq_hz, 2.5 * scale);
        }
    }

    #[test]
    fn ma_pair_becomes_real_and_imaginary() {
        let (re, im) = to_re_im(0.5, 90.0, DataFormat::Ma);
        assert_close(re, 0.0);
        assert_close(im, 0.5);
    }

    #[test]
    fn db_pair_becomes_real_and_imaginary() {
        let (re, im) = to_re_im(-6.0206, 0.0, DataFormat::Db);
        assert_close(re, 0.5);
        assert_close(im, 0.0);
    }

    #[test]
    fn ri_pair_is_unchanged() {
        assert_eq!(to_re_im(0.25, -0.5, DataFormat::Ri), (0.25, -0.5));
    }

    #[test]
    fn ri_pair_becomes_magnitude_and_angle() {
        let (magnitude, angle) = to_mag_ang(0.0, 0.5, DataFormat::Ri);
        assert_close(magnitude, 0.5);
        assert_close(angle, 90.0);
    }

    #[test]
    fn truncated_tail_keeps_the_complete_rows_and_warns() {
        let text = "1.0 1 0\n2.0 2 0\n3.0\n";
        let (rows, warnings) = parse_rows(text, &Header::default(), 1).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "source.touchstone-truncated");
    }

    #[test]
    fn no_rows_is_an_error() {
        let error = parse_rows("! only comments\n# GHz S MA R 50\n", &Header::default(), 2)
            .expect_err("empty file");
        assert_eq!(error[0].code, "source.touchstone-empty");
    }

    #[test]
    fn non_finite_row_is_skipped_with_a_warning() {
        let text = "1.0 nan 0\n2.0 0.5 0\n";
        let (rows, warnings) = parse_rows(text, &Header::default(), 1).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_close(rows[0].freq_hz, 2e9);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "source.touchstone-non-finite");
    }

    #[test]
    fn inline_comments_are_ignored() {
        let text = "1.0 0.5 90 ! measurement one\n";
        let (rows, _) = parse_rows(text, &Header::default(), 1).expect("rows");
        assert_eq!(rows[0].pairs, vec![0.5, 90.0]);
    }
}
