// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Series point extraction: turns parsed Touchstone rows into the JSON point
//! shapes the ECharts option expects, one shape per mode family.
//!
//! Mirrors `snp_extract_series` in `../mars-doc/md2slides/lua/echarts.lua`
//! (l. 866-930), including its `%.6f` / `%.4f` rounding so the emitted numbers
//! match the filter within rounding.

use serde_json::Value;

use super::data::{Row, to_mag_ang, to_re_im};
use super::header::Header;
use super::modes::{Mode, ModeKind};
use super::stability::{from_s_matrix, select};

/// Extracts the data points of one mode.
///
/// The port count is recovered from the row width (`2·N²` pair values), so a
/// row of a 3-port file locates `S33` correctly. Stability factors read the
/// fixed 2-port layout. Non-finite rows are skipped, never plotted.
pub fn series_points(rows: &[Row], mode: &Mode, header: &Header) -> Vec<Value> {
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(point) = point_for_row(row, mode, header) {
            points.push(point);
        }
    }
    points
}

fn point_for_row(row: &Row, mode: &Mode, header: &Header) -> Option<Value> {
    let freq_ghz = round(row.freq_hz / 1e9, 6);
    if !freq_ghz.is_finite() {
        return None;
    }

    // Stability factors have no port indices and always read a 2-port row.
    let Some((i, j)) = mode.ports else {
        let matrix = two_port_matrix(row, header)?;
        let stability = from_s_matrix(matrix)?;
        let value = select(&mode.kind, &stability)?;
        return point(freq_ghz, value, 4);
    };

    let ports = ports_from_pairs(row.pairs.len())?;
    let index = 2 * ((i - 1) * ports + (j - 1));
    let v1 = *row.pairs.get(index)?;
    let v2 = *row.pairs.get(index + 1)?;

    match mode.kind {
        ModeKind::Smith => {
            let (re, im) = to_re_im(v1, v2, header.format);
            named_point(freq_ghz, re, im, 6, 6)
        }
        ModeKind::Polar => {
            let (re, im) = to_re_im(v1, v2, header.format);
            let radius = re.hypot(im);
            let theta = im.atan2(re).to_degrees();
            named_point(freq_ghz, radius, theta, 6, 4)
        }
        ModeKind::Mag => {
            let (magnitude, _) = to_mag_ang(v1, v2, header.format);
            point(freq_ghz, magnitude, 6)
        }
        ModeKind::MagDb => {
            let (magnitude, _) = to_mag_ang(v1, v2, header.format);
            let db = if magnitude > 0.0 {
                20.0 * magnitude.log10()
            } else {
                -200.0
            };
            point(freq_ghz, db, 4)
        }
        ModeKind::Ang => {
            let (_, angle) = to_mag_ang(v1, v2, header.format);
            point(freq_ghz, angle, 4)
        }
        ModeKind::Re => {
            let (re, _) = to_re_im(v1, v2, header.format);
            point(freq_ghz, re, 6)
        }
        ModeKind::Im => {
            let (_, im) = to_re_im(v1, v2, header.format);
            point(freq_ghz, im, 6)
        }
        // Stability modes never carry ports; indexed stability kinds are not a
        // real spelling, so nothing is plotted.
        _ => None,
    }
}

/// Recovers the port count from a row width (`2·N²` pair values).
fn ports_from_pairs(pairs: usize) -> Option<usize> {
    if pairs == 0 || !pairs.is_multiple_of(2) {
        return None;
    }
    let ports = (pairs / 2).isqrt();
    (2 * ports * ports == pairs).then_some(ports)
}

/// Reads the fixed 2-port layout (`S11, S12, S21, S22`) of one row.
pub(crate) fn two_port_matrix(row: &Row, header: &Header) -> Option<[[(f64, f64); 2]; 2]> {
    if row.pairs.len() < 8 {
        return None;
    }
    let value = |index: usize| {
        to_re_im(
            row.pairs[2 * index],
            row.pairs[2 * index + 1],
            header.format,
        )
    };
    Some([[value(0), value(1)], [value(2), value(3)]])
}

/// `[freq, value]` with the given number of decimals, skipping non-finite data.
fn point(freq_ghz: f64, value: f64, decimals: u32) -> Option<Value> {
    let value = round(value, decimals);
    if !value.is_finite() {
        return None;
    }
    Some(Value::Array(vec![number(freq_ghz), number(value)]))
}

/// `{"name": "<freq> GHz", "value": [a, b]}` for Smith and polar modes.
fn named_point(freq_ghz: f64, a: f64, b: f64, decimals_a: u32, decimals_b: u32) -> Option<Value> {
    let a = round(a, decimals_a);
    let b = round(b, decimals_b);
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    Some(serde_json::json!({
        "name": format!("{freq_ghz:.4} GHz"),
        "value": [a, b],
    }))
}

fn number(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// Rounds to `decimals` places, as the Lua `string.format` does.
pub(crate) fn round(value: f64, decimals: u32) -> f64 {
    let scale = 10f64.powi(decimals as i32);
    (value * scale).round() / scale
}

/// Formats with `%.<precision>g` semantics (C/Lua): `precision` significant
/// digits, trailing zeros and a bare decimal point removed, fixed or
/// scientific notation following the usual `%g` rule.
pub(crate) fn format_g(value: f64, precision: usize) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let precision = precision.max(1);
    let exponent = value.abs().log10().floor() as i32;
    if exponent < -4 || exponent >= precision as i32 {
        let mantissa = value / 10f64.powi(exponent);
        let mut text = format!("{:.*}", precision - 1, mantissa);
        if text.contains('.') {
            text = text.trim_end_matches('0').trim_end_matches('.').to_string();
        }
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{text}e{sign}{:02}", exponent.abs())
    } else {
        let decimals = (precision as i32 - 1 - exponent).max(0) as usize;
        let mut text = format!("{value:.decimals$}");
        if text.contains('.') {
            text = text.trim_end_matches('0').trim_end_matches('.').to_string();
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::series_points;
    use crate::touchstone::header::{DataFormat, FreqUnit, Header};
    use crate::touchstone::modes::{Mode, ModeKind, Plane, parse_mode};
    use crate::touchstone::{Row, Touchstone, parse_touchstone};

    fn header(format: DataFormat) -> Header {
        Header {
            format,
            ..Header::default()
        }
    }

    fn one_port(freq_hz: f64, magnitude: f64, angle: f64) -> Vec<Row> {
        vec![Row {
            freq_hz,
            pairs: vec![magnitude, angle],
        }]
    }

    /// 2-port row in row-major order: S11, S12, S21, S22 (MA pairs).
    fn two_port(s11: (f64, f64), s12: (f64, f64), s21: (f64, f64), s22: (f64, f64)) -> Vec<Row> {
        vec![Row {
            freq_hz: 1e9,
            pairs: vec![s11.0, s11.1, s12.0, s12.1, s21.0, s21.1, s22.0, s22.1],
        }]
    }

    fn points(rows: &[Row], mode: &str) -> Vec<Value> {
        let options = header(DataFormat::Ma);
        series_points(rows, &parse_mode(mode).expect(mode), &options)
    }

    #[test]
    fn magnitude_is_linear_against_ghz() {
        let rows = one_port(2.5e9, 0.5, 90.0);
        assert_eq!(points(&rows, "magS11"), vec![json!([2.5, 0.5])]);
    }

    #[test]
    fn magnitude_in_db_is_twenty_log_ten() {
        let rows = one_port(1e9, 0.5, 0.0);
        assert_eq!(points(&rows, "magS11_dB"), vec![json!([1.0, -6.0206])]);
    }

    #[test]
    fn zero_magnitude_floors_db_at_minus_two_hundred() {
        let rows = one_port(1e9, 0.0, 0.0);
        assert_eq!(points(&rows, "magS11_dB"), vec![json!([1.0, -200.0])]);
    }

    #[test]
    fn angle_real_and_imaginary_keep_their_shapes() {
        let rows = one_port(1e9, 0.5, 90.0);
        assert_eq!(points(&rows, "angS11"), vec![json!([1.0, 90.0])]);
        assert_eq!(points(&rows, "reS11"), vec![json!([1.0, 0.0])]);
        assert_eq!(points(&rows, "imS11"), vec![json!([1.0, 0.5])]);
    }

    #[test]
    fn smith_points_carry_a_frequency_name() {
        let rows = two_port((0.0, 0.0), (0.0, 0.0), (0.5, 90.0), (0.0, 0.0));
        assert_eq!(
            points(&rows, "S21_smith"),
            vec![json!({"name": "1.0000 GHz", "value": [0.0, 0.5]})]
        );
    }

    #[test]
    fn polar_points_carry_radius_and_theta() {
        let rows = one_port(1e9, 0.5, 90.0);
        assert_eq!(
            points(&rows, "S11_polar"),
            vec![json!({"name": "1.0000 GHz", "value": [0.5, 90.0]})]
        );
    }

    #[test]
    fn ri_format_is_converted_to_magnitude_and_angle() {
        let rows = vec![Row {
            freq_hz: 1e9,
            pairs: vec![0.0, 0.5],
        }];
        let options = header(DataFormat::Ri);
        let mode = parse_mode("S11_polar").expect("mode");
        assert_eq!(
            series_points(&rows, &mode, &options),
            vec![json!({"name": "1.0000 GHz", "value": [0.5, 90.0]})]
        );
    }

    #[test]
    fn db_format_magnitude_is_linearized() {
        let rows = vec![Row {
            freq_hz: 1e9,
            pairs: vec![-6.0206, 0.0],
        }];
        let options = header(DataFormat::Db);
        let mode = parse_mode("magS11").expect("mode");
        let value = &series_points(&rows, &mode, &options)[0][1];
        assert!((value.as_f64().expect("number") - 0.5).abs() < 1e-4);
    }

    #[test]
    fn third_port_parameter_is_located_by_row_width() {
        let mut pairs = vec![0.0; 18];
        pairs[16] = 0.25;
        pairs[17] = 0.0;
        let rows = vec![Row {
            freq_hz: 3e9,
            pairs,
        }];
        assert_eq!(points(&rows, "magS33"), vec![json!([3.0, 0.25])]);
    }

    #[test]
    fn stability_points_use_the_fixed_two_port_layout() {
        // Matched thru: K = 1 at 1 GHz.
        let rows = two_port((0.0, 0.0), (1.0, 0.0), (1.0, 0.0), (0.0, 0.0));
        assert_eq!(points(&rows, "rollet"), vec![json!([1.0, 1.0])]);
        assert_eq!(points(&rows, "det_dB"), vec![json!([1.0, 0.0])]);
    }

    #[test]
    fn non_finite_rows_are_skipped() {
        let rows = vec![
            Row {
                freq_hz: 1e9,
                pairs: vec![f64::NAN, 0.0],
            },
            Row {
                freq_hz: 2e9,
                pairs: vec![0.5, 0.0],
            },
        ];
        assert_eq!(points(&rows, "magS11"), vec![json!([2.0, 0.5])]);
    }

    #[test]
    fn a_missing_port_is_skipped_instead_of_panicking() {
        let rows = one_port(1e9, 0.5, 0.0);
        assert!(points(&rows, "magS22").is_empty());
    }

    #[test]
    fn a_non_stability_mode_is_not_plotted_from_stability() {
        let rows = one_port(1e9, 0.5, 0.0);
        let stability = Mode {
            kind: ModeKind::StabCircle(Plane::Source),
            ports: None,
        };
        assert!(series_points(&rows, &stability, &Header::default()).is_empty());
    }

    #[test]
    fn real_file_rows_extract_every_frequency() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/sources/sparams/sparams_magS21_dB.s2p"
        ))
        .expect("fixture");
        let data: Touchstone = parse_touchstone(&text, 2).expect("touchstone");
        assert_eq!(data.header.freq_unit, FreqUnit::Hz);
        let mode = parse_mode("magS21_dB").expect("mode");
        let points = series_points(&data.rows, &mode, &data.header);
        assert_eq!(points.len(), data.rows.len());
        assert!(points.iter().all(|point| point.is_array()));
    }
}
