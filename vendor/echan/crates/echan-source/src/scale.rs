// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Shared engineering-notation scale for `.mdm` and `.gnu` axes.

/// Engineering notation (SI) for a reference magnitude.
#[derive(Clone, Debug, PartialEq)]
pub struct Eng {
    pub factor: f64,
    pub exp: i32,
    pub label: String,
}

/// `None` for zero and the comfortable `[1e-3, 1e4)` band; otherwise a
/// multiple-of-three exponent and its `×10ⁿ` label.
pub fn eng_scale(vref: f64) -> Option<Eng> {
    let magnitude = vref.abs();
    if !magnitude.is_finite() || magnitude == 0.0 {
        return None;
    }
    if (1e-3..1e4).contains(&magnitude) {
        return None;
    }
    let exp = magnitude.log10().floor() as i32;
    let eng_exp = (exp as f64 / 3.0).floor() as i32 * 3;
    let digits = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    let mut superscript = String::new();
    if eng_exp < 0 {
        superscript.push('⁻');
    }
    for character in eng_exp.abs().to_string().chars() {
        superscript.push(digits[character.to_digit(10).expect("digit") as usize]);
    }
    Some(Eng {
        factor: 10f64.powi(eng_exp),
        exp: eng_exp,
        label: format!("×10{superscript}"),
    })
}

#[cfg(test)]
mod tests {
    use super::eng_scale;

    #[test]
    fn scales_only_outside_the_comfortable_band() {
        assert_eq!(eng_scale(0.0), None);
        assert_eq!(eng_scale(9999.0), None);
        assert_eq!(eng_scale(1e-3), None);
        let high = eng_scale(10_000.0).unwrap();
        assert_eq!(
            (high.factor, high.exp, high.label.as_str()),
            (1e3, 3, "×10³")
        );
        assert_eq!(eng_scale(5e8).unwrap().label, "×10⁶");
        assert_eq!(eng_scale(5e10).unwrap().label, "×10⁹");
        assert_eq!(eng_scale(1.9e-7).unwrap().label, "×10⁻⁹");
        assert_eq!(eng_scale(-2.5e7).unwrap().label, "×10⁶");
        assert_eq!(eng_scale(f64::NAN), None);
        assert_eq!(eng_scale(f64::INFINITY), None);
    }
}
