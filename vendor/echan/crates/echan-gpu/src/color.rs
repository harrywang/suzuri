// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Colour mapping from CSS strings to GPUI colours.

use gpui::{Hsla, Rgba};

/// Maps a scene colour string and an optional opacity to a GPUI colour.
///
/// Returns `None` when the string is not a supported CSS colour; callers pick
/// their own fallback. `opacity` multiplies the colour's own alpha, matching the
/// SVG writer's `fill-opacity` / `stroke-opacity` behaviour. Hex and `rgb()` /
/// `rgba()` are parsed by `echan-render`; CSS named colours and `hsl()` /
/// `hsla()` are resolved here through `svgtypes`, so canonical SVG output keeps
/// its existing colour semantics.
pub(crate) fn hsla(color: &str, opacity: Option<f64>) -> Option<Hsla> {
    let (red, green, blue, alpha) = match echan_render::parse_color(color) {
        Some(channels) => channels,
        None => {
            let text = color.trim();
            // Keep malformed hex out of svgtypes, whose parser treats non-hex
            // digits as zero instead of rejecting them.
            if text.starts_with('#') {
                return None;
            }
            let parsed: svgtypes::Color = text.parse().ok()?;
            (
                f64::from(parsed.red),
                f64::from(parsed.green),
                f64::from(parsed.blue),
                f64::from(parsed.alpha) / 255.0,
            )
        }
    };
    let color = Hsla::from(Rgba {
        r: (red / 255.0) as f32,
        g: (green / 255.0) as f32,
        b: (blue / 255.0) as f32,
        a: alpha as f32,
    });
    Some(match opacity {
        Some(opacity) => color.opacity(opacity as f32),
        None => color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_rgba() {
        let red = hsla("#ff0000", None).expect("#ff0000");
        assert!((red.h * 360.0).abs() < 0.01 || (red.h * 360.0 - 360.0).abs() < 0.01);
        assert!((red.a - 1.0).abs() < 0.001);

        let half = hsla("rgba(0,0,0,0.5)", None).expect("rgba");
        assert!((half.a - 0.5).abs() < 0.001);
    }

    #[test]
    fn applies_fill_opacity() {
        let half = hsla("#ffffff", Some(0.5)).expect("#ffffff");
        assert!((half.a - 0.5).abs() < 0.001);
    }

    #[test]
    fn transparent_is_alpha_zero() {
        assert_eq!(hsla("transparent", None).expect("transparent").a, 0.0);
    }

    #[test]
    fn resolves_named_css_colours() {
        let white = hsla("white", None).expect("white");
        assert!((white.a - 1.0).abs() < 0.001);
        assert!(white.l > 0.99, "white lightness = {}", white.l);

        let black = hsla("black", None).expect("black");
        assert!(black.l < 0.01, "black lightness = {}", black.l);

        let steelblue = hsla("steelblue", None).expect("steelblue");
        assert!((steelblue.a - 1.0).abs() < 0.001);
        assert!((0.0..=1.0).contains(&steelblue.l));

        // CSS colour keywords are case-insensitive.
        assert_eq!(hsla("White", None), hsla("white", None));
    }

    #[test]
    fn unknown_colour_is_none() {
        assert!(hsla("not-a-colour", None).is_none());
    }
}
