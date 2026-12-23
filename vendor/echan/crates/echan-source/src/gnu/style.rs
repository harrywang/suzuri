// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Gnuplot style, colour and marker resolution.
//!
//! Tables and semantics mirror the deck Lua filter
//! (`../mars-doc/md2slides/lua/echarts.lua`: `GNU_STYLE` 1333-1346,
//! `GNU_COLORS`/`gnu_resolve_color` 1348-1374, `PT_MAP` 2615-2647).

use serde_json::{Value, json};

/// Resolved drawing style for one clause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GnuStyle {
    pub etype: &'static str, // "line" | "scatter" | "bar"
    pub symbol: &'static str,
    pub symbol_size: i32,
}

/// Point marker shape for an explicit `pt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Marker {
    pub symbol: &'static str,
    pub size: i32,
    pub filled: bool,
}

/// Maps a gnuplot `with` style name to the echan series kind and marker.
pub(crate) fn lookup_style(name: &str) -> Option<GnuStyle> {
    match name.to_ascii_lowercase().as_str() {
        "lines" | "l" | "steps" | "fsteps" | "histeps" => Some(GnuStyle {
            etype: "line",
            symbol: "none",
            symbol_size: 0,
        }),
        "linespoints" | "lp" => Some(GnuStyle {
            etype: "line",
            symbol: "circle",
            symbol_size: 5,
        }),
        "points" | "p" => Some(GnuStyle {
            etype: "scatter",
            symbol: "circle",
            symbol_size: 5,
        }),
        "dots" | "d" => Some(GnuStyle {
            etype: "scatter",
            symbol: "circle",
            symbol_size: 2,
        }),
        "impulses" => Some(GnuStyle {
            etype: "bar",
            symbol: "none",
            symbol_size: 0,
        }),
        _ => None,
    }
}

/// Resolves a gnuplot colour token to `#rrggbb`, or `None` for an unknown name.
///
/// `#rrggbb`, bare `rrggbb` (exactly 6 hex digits) and `0xRRGGBB` forms are
/// accepted; named colours use the Lua `GNU_COLORS` table. Unknown names return
/// `None` so the caller can fall back to the palette colour.
pub(crate) fn resolve_color(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if is_hex6(hex) {
            return Some(format!("#{}", hex.to_ascii_lowercase()));
        }
        return None;
    }
    if is_hex6(trimmed) {
        return Some(format!("#{}", trimmed.to_ascii_lowercase()));
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(format!("#{}", hex.to_ascii_lowercase()));
        }
        return None;
    }

    let mapped = match trimmed.to_ascii_lowercase().as_str() {
        "red" => "#e05c5c",
        "green" => "#5cb85c",
        "blue" => "#5b9bd5",
        "yellow" => "#e8c547",
        "orange" => "#ed7d31",
        "purple" => "#9b59b6",
        "cyan" => "#1abc9c",
        "magenta" => "#e91e8c",
        "black" => "#ffffff",
        "white" => "#ffffff",
        "gray" => "#aaaaaa",
        "grey" => "#aaaaaa",
        "dark-red" => "#c0392b",
        "dark-green" => "#27ae60",
        "dark-blue" => "#2980b9",
        "dark-orange" => "#d35400",
        _ => return None,
    };
    Some(mapped.to_string())
}

fn is_hex6(value: &str) -> bool {
    value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Maps a gnuplot `pt` to a marker. `pt == 0` means no symbol (`None`).
pub(crate) fn pointtype_marker(pt: i32) -> Option<Marker> {
    match pt {
        0 => None,
        4 => Some(Marker {
            symbol: "rect",
            size: 7,
            filled: false,
        }),
        5 => Some(Marker {
            symbol: "rect",
            size: 7,
            filled: true,
        }),
        6 => Some(Marker {
            symbol: "circle",
            size: 7,
            filled: false,
        }),
        7 => Some(Marker {
            symbol: "circle",
            size: 7,
            filled: true,
        }),
        8 => Some(Marker {
            symbol: "triangle",
            size: 7,
            filled: false,
        }),
        9 => Some(Marker {
            symbol: "triangle",
            size: 7,
            filled: true,
        }),
        11 => Some(Marker {
            symbol: "path://M0,10 L10,-10 L-10,-10 Z",
            size: 7,
            filled: false,
        }),
        12 => Some(Marker {
            symbol: "diamond",
            size: 7,
            filled: false,
        }),
        13 => Some(Marker {
            symbol: "diamond",
            size: 7,
            filled: true,
        }),
        _ => Some(Marker {
            symbol: "circle",
            size: 6,
            filled: true,
        }),
    }
}

/// Builds the ECharts `itemStyle` for a marker colour/fill combination.
pub(crate) fn item_style(color: &str, filled: bool) -> Value {
    if filled {
        json!({ "color": color })
    } else {
        json!({ "color": "transparent", "borderColor": color, "borderWidth": 2 })
    }
}

#[cfg(test)]
mod tests {
    use super::{GnuStyle, Marker, item_style, lookup_style, pointtype_marker, resolve_color};
    use serde_json::json;

    #[test]
    fn lookup_style_matches_lua_table() {
        assert_eq!(
            lookup_style("linespoints"),
            Some(GnuStyle {
                etype: "line",
                symbol: "circle",
                symbol_size: 5,
            })
        );
        assert_eq!(
            lookup_style("lp"),
            Some(GnuStyle {
                etype: "line",
                symbol: "circle",
                symbol_size: 5,
            })
        );
        assert_eq!(
            lookup_style("steps"),
            Some(GnuStyle {
                etype: "line",
                symbol: "none",
                symbol_size: 0,
            })
        );
        assert_eq!(
            lookup_style("points"),
            Some(GnuStyle {
                etype: "scatter",
                symbol: "circle",
                symbol_size: 5,
            })
        );
        assert_eq!(
            lookup_style("dots"),
            Some(GnuStyle {
                etype: "scatter",
                symbol: "circle",
                symbol_size: 2,
            })
        );
        assert_eq!(
            lookup_style("impulses"),
            Some(GnuStyle {
                etype: "bar",
                symbol: "none",
                symbol_size: 0,
            })
        );
        assert_eq!(lookup_style("bogus"), None);
    }

    #[test]
    fn resolve_color_handles_hex_0x_and_names() {
        assert_eq!(resolve_color("0xFF0014"), Some("#ff0014".to_string()));
        assert_eq!(resolve_color("#FF0014"), Some("#ff0014".to_string()));
        assert_eq!(resolve_color("FF0014"), Some("#ff0014".to_string()));
        assert_eq!(resolve_color("black"), Some("#ffffff".to_string()));
        assert_eq!(resolve_color("dark-red"), Some("#c0392b".to_string()));
        assert_eq!(resolve_color("nope"), None);
    }

    #[test]
    fn pointtype_marker_maps_shapes() {
        assert_eq!(pointtype_marker(0), None);
        assert_eq!(
            pointtype_marker(6),
            Some(Marker {
                symbol: "circle",
                size: 7,
                filled: false,
            })
        );
        assert_eq!(
            pointtype_marker(7),
            Some(Marker {
                symbol: "circle",
                size: 7,
                filled: true,
            })
        );
        assert_eq!(
            pointtype_marker(11),
            Some(Marker {
                symbol: "path://M0,10 L10,-10 L-10,-10 Z",
                size: 7,
                filled: false,
            })
        );
        assert_eq!(
            pointtype_marker(99),
            Some(Marker {
                symbol: "circle",
                size: 6,
                filled: true,
            })
        );
    }

    #[test]
    fn item_style_distinguishes_filled_and_hollow() {
        assert_eq!(item_style("#abc", true), json!({"color": "#abc"}));
        assert_eq!(
            item_style("#abc", false),
            json!({"color": "transparent", "borderColor": "#abc", "borderWidth": 2})
        );
    }
}
