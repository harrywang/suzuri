// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Stability factors (Rollett K, |Δ|, µ, µ′) and stability circles for a 2-port
//! S matrix, plus the visible-arc sampling used by the Smith chart and the
//! `freq=` row selection.
//!
//! Mirrors `stability_from_complex`, `stability_circles_from_complex`,
//! `smith_stab_circle_points`, `stab_select_frequencies`, and
//! `stability_select` in `../mars-doc/md2slides/lua/echarts.lua`
//! (l. 592-804, 841-864), with the same formulas, epsilons, and sampling.

use super::modes::ModeKind;

/// Radius of the visible Smith disk used for stability circles: 5 % of margin
/// around the unit circle (`SMITH_STAB_MARGIN` in the Lua).
pub const STAB_MARGIN: f64 = 1.05;

/// Angular steps of a plotted stability circle (`smith_stab_circle_points`).
pub const CIRCLE_STEPS: usize = 72;

/// Degenerate-circle / unilateral threshold.
const EPSILON: f64 = 1e-15;

/// Stability factors of one frequency point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stability {
    pub det_re: f64,
    pub det_im: f64,
    /// Rollett factor; `None` for a unilateral device (`|S12·S21| ≈ 0`).
    pub k: Option<f64>,
    pub mu: Option<f64>,
    pub mup: Option<f64>,
}

/// Stability circles of one frequency point, in the load (ΓL) and source (ΓS)
/// planes. Each circle is `(center_re, center_im, radius)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Circles {
    pub load: Option<(f64, f64, f64)>,
    pub source: Option<(f64, f64, f64)>,
    /// `|S22| < 1`: the origin of the load plane is stable.
    pub load_stable_at_origin: bool,
    /// `|S11| < 1`: the origin of the source plane is stable.
    pub source_stable_at_origin: bool,
}

/// Computes the stability factors from a 2×2 S matrix indexed `[i][j]`.
///
/// Returns `None` when a component is not finite, so callers never plot NaN.
pub fn from_s_matrix(m: [[(f64, f64); 2]; 2]) -> Option<Stability> {
    if !m
        .iter()
        .flatten()
        .all(|(re, im)| re.is_finite() && im.is_finite())
    {
        return None;
    }
    let [(r11, i11), (r12, i12)] = m[0];
    let [(r21, i21), (r22, i22)] = m[1];

    let m11sq = r11 * r11 + i11 * i11;
    let m22sq = r22 * r22 + i22 * i22;

    // Δ = S11·S22 − S12·S21 (complex product).
    let det_re = (r11 * r22 - i11 * i22) - (r12 * r21 - i12 * i21);
    let det_im = (r11 * i22 + i11 * r22) - (r12 * i21 + i12 * r21);
    let detsq = det_re * det_re + det_im * det_im;

    // |S12·S21| = |S12|·|S21|.
    let s1221 = ((r12 * r12 + i12 * i12) * (r21 * r21 + i21 * i21)).sqrt();

    let k = (s1221 > EPSILON).then(|| (1.0 - m11sq - m22sq + detsq) / (2.0 * s1221));

    // µ = (1 − |S22|²) / (|S11 − Δ·S22*| + |S12·S21|).
    let xr = det_re * r22 + det_im * i22;
    let xi = det_im * r22 - det_re * i22;
    let (xre, xim) = (r11 - xr, i11 - xi);
    let denom_mu = (xre * xre + xim * xim).sqrt() + s1221;
    let mu = (denom_mu > EPSILON).then(|| (1.0 - m22sq) / denom_mu);

    // µ′ = same structure with S11 and S22 swapped.
    let yr = det_re * r11 + det_im * i11;
    let yi = det_im * r11 - det_re * i11;
    let (vre, vim) = (r22 - yr, i22 - yi);
    let denom_mup = (vre * vre + vim * vim).sqrt() + s1221;
    let mup = (denom_mup > EPSILON).then(|| (1.0 - m11sq) / denom_mup);

    Some(Stability {
        det_re,
        det_im,
        k,
        mu,
        mup,
    })
}

/// Selects the scalar a stability `ModeKind` plots.
pub fn select(kind: &ModeKind, stability: &Stability) -> Option<f64> {
    let det = stability.det_re.hypot(stability.det_im);
    match kind {
        ModeKind::Rollet => stability.k,
        ModeKind::Det => Some(det),
        ModeKind::DetDb => Some(det_db(det)),
        ModeKind::Mu => stability.mu,
        ModeKind::MuPrime => stability.mup,
        ModeKind::MuDb => stability.mu.map(det_db),
        ModeKind::MuPrimeDb => stability.mup.map(det_db),
        _ => None,
    }
}

/// `20·log10(value)`, floored at −200 dB as in the Lua filter.
fn det_db(value: f64) -> f64 {
    if value > 0.0 {
        20.0 * value.log10()
    } else {
        -200.0
    }
}

/// Computes the stability circles from a 2×2 S matrix indexed `[i][j]`.
///
/// A circle is `None` when it is degenerate: unilateral device
/// (`|S12·S21| ≈ 0`) or infinite radius (`|Sii|² = |Δ|²`).
pub fn circles_from_s_matrix(m: [[(f64, f64); 2]; 2]) -> Option<Circles> {
    let stability = from_s_matrix(m)?;
    let [(r11, i11), (r12, i12)] = m[0];
    let [(r21, i21), (r22, i22)] = m[1];

    let (dr, di) = (stability.det_re, stability.det_im);
    let dsq = dr * dr + di * di;
    let m11sq = r11 * r11 + i11 * i11;
    let m22sq = r22 * r22 + i22 * i22;
    let s1221 = ((r12 * r12 + i12 * i12) * (r21 * r21 + i21 * i21)).sqrt();

    let origin = Circles {
        load: None,
        source: None,
        load_stable_at_origin: m22sq < 1.0,
        source_stable_at_origin: m11sq < 1.0,
    };
    if s1221 <= EPSILON {
        return Some(origin);
    }

    // Load circle: C_L = (S22* − Δ*·S11) / (|S22|² − |Δ|²).
    let ds11_re = dr * r11 + di * i11;
    let ds11_im = dr * i11 - di * r11;
    let denom_load = m22sq - dsq;
    let load = (denom_load.abs() > EPSILON).then(|| {
        (
            (r22 - ds11_re) / denom_load,
            (-i22 - ds11_im) / denom_load,
            s1221 / denom_load.abs(),
        )
    });

    // Source circle: C_S = (S11* − Δ*·S22) / (|S11|² − |Δ|²).
    let ds22_re = dr * r22 + di * i22;
    let ds22_im = dr * i22 - di * r22;
    let denom_source = m11sq - dsq;
    let source = (denom_source.abs() > EPSILON).then(|| {
        (
            (r11 - ds22_re) / denom_source,
            (-i11 - ds22_im) / denom_source,
            s1221 / denom_source.abs(),
        )
    });

    Some(Circles {
        load,
        source,
        ..origin
    })
}

/// Samples the visible part of a circle inside the `STAB_MARGIN` disk.
///
/// A circle fully inside the disk is sampled whole (`max(steps, 36)` steps),
/// a crossing circle only its visible arc (`max(steps, 12)` steps), and a
/// circle entirely outside (or concentrically larger) returns `None`.
pub fn arc_points(center: (f64, f64), radius: f64, steps: usize) -> Option<Vec<(f64, f64)>> {
    let (cr, ci) = center;
    let distance = cr.hypot(ci);

    if distance + radius <= STAB_MARGIN {
        let steps = steps.max(36);
        return Some(sample(cr, ci, radius, 0.0, std::f64::consts::TAU, steps));
    }
    if distance > STAB_MARGIN + radius {
        return None;
    }
    if distance < 1e-12 {
        // Concentric and larger than the margin disk: nothing visible.
        return None;
    }

    // |C + r·e^{jθ}| = R  ⇔  cos(φ − θ) = (R² − d² − r²) / (2·r·d).
    let phi = ci.atan2(cr);
    let cos_val = (STAB_MARGIN * STAB_MARGIN - distance * distance - radius * radius)
        / (2.0 * radius * distance);
    if cos_val >= 1.0 || cos_val <= -1.0 {
        // Tangent to the margin disk: no visible arc.
        return None;
    }
    let psi = cos_val.acos();
    let start = phi + psi;
    let end = phi - psi + std::f64::consts::TAU;
    let steps = steps.max(12);
    Some(sample(cr, ci, radius, start, end, steps))
}

fn sample(cr: f64, ci: f64, radius: f64, start: f64, end: f64, steps: usize) -> Vec<(f64, f64)> {
    (0..=steps)
        .map(|k| {
            let theta = start + (end - start) * (k as f64) / (steps as f64);
            (cr + radius * theta.cos(), ci + radius * theta.sin())
        })
        .collect()
}

/// Picks the row indices matching a `freq=` attribute (GHz), or every row when
/// the attribute is absent/empty/`all`. Indices are zero-based and sorted.
///
/// A requested frequency matches when `|f − w| < 1e-6·max(1, |w|)`. When no
/// request matches, the error lists the available frequencies.
pub fn select_frequencies(
    attribute: Option<&str>,
    freqs_ghz: &[f64],
) -> Result<Vec<usize>, String> {
    let all = || (0..freqs_ghz.len()).collect::<Vec<_>>();
    let Some(attribute) = attribute.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(all());
    };
    if attribute.eq_ignore_ascii_case("all") {
        return Ok(all());
    }

    let wanted: Vec<f64> = attribute
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|token| !token.is_empty())
        .filter_map(|token| token.parse::<f64>().ok())
        .collect();
    if wanted.is_empty() {
        return Err(format!(
            "invalid freq attribute '{attribute}': expected a comma-separated list of \
             frequencies in GHz, or 'all'"
        ));
    }

    let mut selected = Vec::new();
    for wanted in &wanted {
        let tolerance = 1e-6 * wanted.abs().max(1.0);
        if let Some(index) = freqs_ghz
            .iter()
            .position(|freq| (freq - wanted).abs() < tolerance)
        {
            selected.push(index);
        }
    }
    if selected.is_empty() {
        let available: Vec<String> = freqs_ghz.iter().map(|freq| format!("{freq:.6}")).collect();
        return Err(format!(
            "no frequency from freq='{attribute}' matched; available frequencies in GHz: {}",
            available.join(", ")
        ));
    }
    selected.sort_unstable();
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::{
        CIRCLE_STEPS, Circles, Stability, arc_points, circles_from_s_matrix, from_s_matrix, select,
        select_frequencies,
    };
    use crate::touchstone::data::to_re_im;
    use crate::touchstone::header::DataFormat;
    use crate::touchstone::modes::ModeKind;

    /// Matched thru: `S11 = S22 = 0`, `S12 = S21 = 1`.
    fn thru() -> [[(f64, f64); 2]; 2] {
        [[(0.0, 0.0), (1.0, 0.0)], [(1.0, 0.0), (0.0, 0.0)]]
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    fn ma(magnitude: f64, angle: f64) -> (f64, f64) {
        to_re_im(magnitude, angle, DataFormat::Ma)
    }

    /// First row of `stability_demo_MA.s2p` (0.5 GHz), in MA notation.
    fn active_case() -> [[(f64, f64); 2]; 2] {
        [
            [ma(0.70720291, -102.5), ma(0.04037068, 69.0)],
            [ma(15.82995273, 151.0), ma(0.55054801, -171.0)],
        ]
    }

    #[test]
    fn matched_thru_has_unit_stability() {
        let stability = from_s_matrix(thru()).expect("stability");
        assert_close(stability.det_re, -1.0);
        assert_close(stability.det_im, 0.0);
        assert_close(stability.k.expect("K"), 1.0);
        assert_close(stability.mu.expect("mu"), 1.0);
        assert_close(stability.mup.expect("mup"), 1.0);

        assert_close(select(&ModeKind::Det, &stability).expect("det"), 1.0);
        assert_close(select(&ModeKind::DetDb, &stability).expect("det dB"), 0.0);
        assert_close(select(&ModeKind::MuDb, &stability).expect("mu dB"), 0.0);
        assert_close(select(&ModeKind::Rollet, &stability).expect("K"), 1.0);
    }

    #[test]
    fn matched_load_is_degenerate() {
        let zeros = [[(0.0, 0.0); 2]; 2];
        let stability = from_s_matrix(zeros).expect("stability");
        assert_close(stability.det_re, 0.0);
        assert_eq!(stability.k, None);
        assert_eq!(stability.mu, None);
        assert_eq!(stability.mup, None);
        assert_close(
            select(&ModeKind::DetDb, &stability).expect("det dB"),
            -200.0,
        );

        let circles = circles_from_s_matrix(zeros).expect("circles");
        assert_eq!(circles.load, None);
        assert_eq!(circles.source, None);
        assert!(circles.load_stable_at_origin);
        assert!(circles.source_stable_at_origin);
    }

    #[test]
    fn unilateral_device_has_no_k_and_no_circles() {
        let m = [[(0.5, 0.0), (0.0, 0.0)], [(2.0, 0.0), (0.6, 0.0)]];
        let stability = from_s_matrix(m).expect("stability");
        assert_eq!(stability.k, None);

        let circles = circles_from_s_matrix(m).expect("circles");
        assert_eq!(circles.load, None);
        assert_eq!(circles.source, None);
        assert!(circles.load_stable_at_origin);
        assert!(circles.source_stable_at_origin);

        let unstable_load = [[(0.5, 0.0), (0.0, 0.0)], [(2.0, 0.0), (2.0, 0.0)]];
        let circles = circles_from_s_matrix(unstable_load).expect("circles");
        assert!(!circles.load_stable_at_origin);
    }

    #[test]
    fn active_device_is_potentially_unstable_with_finite_circles() {
        let stability = from_s_matrix(active_case()).expect("stability");
        assert!(stability.k.expect("K") < 1.0);
        assert!(stability.mu.expect("mu") < 1.0);

        let circles = circles_from_s_matrix(active_case()).expect("circles");
        for (re, im, radius) in [circles.load, circles.source]
            .into_iter()
            .map(|circle| circle.expect("finite circle"))
        {
            assert!(re.is_finite() && im.is_finite() && radius.is_finite());
            assert!(radius > 0.0);
        }
    }

    #[test]
    fn non_finite_input_is_rejected() {
        let mut m = thru();
        m[0][0] = (f64::NAN, 0.0);
        assert_eq!(from_s_matrix(m), None);
        assert_eq!(circles_from_s_matrix(m), None);
    }

    #[test]
    fn circle_inside_the_margin_is_sampled_whole() {
        let points = arc_points((0.0, 0.0), 0.5, CIRCLE_STEPS).expect("points");
        assert_eq!(points.len(), CIRCLE_STEPS + 1);
        let first = points[0];
        let last = points[points.len() - 1];
        assert_close(first.0, last.0);
        assert_close(first.1, last.1);
    }

    #[test]
    fn circle_crossing_the_margin_keeps_its_visible_arc() {
        let points = arc_points((1.0, 0.0), 0.2, CIRCLE_STEPS).expect("points");
        assert_eq!(points.len(), CIRCLE_STEPS + 1);
        for (re, im) in points {
            let distance = re.hypot(im);
            assert!(
                distance <= super::STAB_MARGIN + 1e-9,
                "point outside the margin disk: {distance}"
            );
        }
    }

    #[test]
    fn circle_outside_the_margin_is_omitted() {
        assert_eq!(arc_points((2.0, 0.0), 0.1, CIRCLE_STEPS), None);
        assert_eq!(arc_points((0.0, 0.0), 2.0, CIRCLE_STEPS), None);
    }

    #[test]
    fn no_frequency_attribute_selects_every_row() {
        let freqs = [0.5, 1.0, 1.5, 2.0];
        assert_eq!(select_frequencies(None, &freqs), Ok(vec![0, 1, 2, 3]));
        assert_eq!(select_frequencies(Some(""), &freqs), Ok(vec![0, 1, 2, 3]));
        assert_eq!(
            select_frequencies(Some("all"), &freqs),
            Ok(vec![0, 1, 2, 3])
        );
        assert_eq!(
            select_frequencies(Some("ALL"), &freqs),
            Ok(vec![0, 1, 2, 3])
        );
    }

    #[test]
    fn requested_frequencies_pick_matching_rows() {
        let freqs = [0.5, 1.0, 1.5, 2.0, 2.5];
        assert_eq!(
            select_frequencies(Some("0.5,1,1.5,2"), &freqs),
            Ok(vec![0, 1, 2, 3])
        );
        assert_eq!(select_frequencies(Some("2, 0.5"), &freqs), Ok(vec![0, 3]));
        // 1e-6 relative tolerance matches a value written with more digits.
        assert_eq!(
            select_frequencies(Some("0.5000000001"), &freqs),
            Ok(vec![0])
        );
    }

    #[test]
    fn a_frequency_miss_lists_the_available_values() {
        let error = select_frequencies(Some("9"), &[0.5, 1.0]).expect_err("miss");
        assert!(error.contains("0.5"));
        assert!(error.contains("1"));

        let error = select_frequencies(Some("nope"), &[0.5]).expect_err("invalid");
        assert!(error.contains("freq"));
    }

    #[test]
    fn select_ignores_non_stability_modes() {
        let stability: Stability = from_s_matrix(thru()).expect("stability");
        assert_eq!(select(&ModeKind::Mag, &stability), None);
    }

    #[test]
    fn circles_struct_exposes_origin_stability() {
        let circles: Circles = circles_from_s_matrix(thru()).expect("circles");
        assert!(circles.load_stable_at_origin);
        assert!(circles.source_stable_at_origin);
    }
}
