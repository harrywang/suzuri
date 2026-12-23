// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Shared assertions for the golden-option tests.
//!
//! The goldens are captured from the deck's Lua filter, so comparison is
//! structural with a numeric tolerance, never raw text equality.

use serde_json::Value;

/// Structural comparison; numbers use the parity tolerance. The Smith
/// template's `axisAspectRatio` is echan-only divergence and is ignored.
#[allow(dead_code)]
pub fn semantic_eq(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Number(actual), Value::Number(expected)) => {
            let actual = actual.as_f64().expect("number");
            let expected = expected.as_f64().expect("number");
            let tolerance = f64::max(1e-6, 1e-6 * expected.abs());
            assert!(
                (actual - expected).abs() <= tolerance,
                "{path}: {actual} != {expected}"
            );
        }
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{path}: length");
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                semantic_eq(actual, expected, &format!("{path}[{index}]"));
            }
        }
        (Value::Object(actual), Value::Object(expected)) => {
            let keys: Vec<&String> = actual.keys().chain(expected.keys()).collect();
            for key in keys {
                if key == "axisAspectRatio" {
                    continue;
                }
                let child = format!("{path}.{key}");
                match (actual.get(key), expected.get(key)) {
                    (Some(actual), Some(expected)) => semantic_eq(actual, expected, &child),
                    (actual, _expected) => panic!(
                        "{child}: present in {} only",
                        if actual.is_some() {
                            "actual"
                        } else {
                            "expected"
                        }
                    ),
                }
            }
        }
        (Value::String(actual), Value::String(expected)) => {
            // The Lua filter concatenates `GRID_XY` (written for
            // `string.format`) instead of formatting it, so its options carry
            // `12%%`. ECharts reads that as 12%; the builder emits the
            // corrected `12%`. Narrow, documented normalization.
            let expected = expected.replace("%%", "%");
            assert_eq!(actual, &expected, "{path}");
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}
