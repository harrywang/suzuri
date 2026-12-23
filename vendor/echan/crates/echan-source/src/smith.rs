// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! The Smith-chart grid template.
//!
//! `smith_base.json` is copied verbatim from `SMITH_BASE` in
//! `../mars-doc/md2slides/lua/echarts.lua` (l. 39-206), MIT, same author — not
//! ECharts source. The Lua template stops before the closing `]` of `series`
//! and the root `}`, because the filter splices its own series in; the bundled
//! copy closes both brackets so `serde_json` can parse it.
//!
//! `with_title` also drops `grid.axisAspectRatio`: keeping a square grid is
//! already implied by the 400×400 `width`/`height`, and echan has no admission
//! entry for that key.

use std::sync::OnceLock;

use serde_json::Value;

/// Parsed template, loaded once.
/// Borrowed view of the bundled Smith grid.
pub struct SmithBase(Value);

impl SmithBase {
    /// Returns the process-wide template.
    pub fn new() -> &'static SmithBase {
        static INSTANCE: OnceLock<SmithBase> = OnceLock::new();
        INSTANCE.get_or_init(|| {
            let value: Value = serde_json::from_str(include_str!("smith_base.json"))
                .expect("the bundled smith template is valid JSON");
            SmithBase(value)
        })
    }

    /// The untouched template.
    pub fn value(&self) -> &Value {
        &self.0
    }

    /// Clones the template, sets `title.text`, and removes
    /// `grid.axisAspectRatio`; nothing else changes.
    pub fn with_title(&self, title: &str) -> Value {
        let mut value = self.0.clone();
        if let Some(object) = value.as_object_mut() {
            if let Some(title_object) = object.get_mut("title").and_then(Value::as_object_mut) {
                title_object.insert("text".to_string(), Value::String(title.to_string()));
            }
            if let Some(grid) = object.get_mut("grid").and_then(Value::as_object_mut) {
                grid.remove("axisAspectRatio");
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::SmithBase;

    #[test]
    fn the_template_is_an_object_with_the_seventeen_grid_series() {
        let value = SmithBase::new().value();
        let object = value.as_object().expect("object");
        assert!(object.contains_key("title"));
        assert!(object.contains_key("grid"));
        let series = value["series"].as_array().expect("series");
        assert_eq!(series.len(), 18);
        let (labels, grid) = series.split_last().expect("series");
        assert_eq!(grid.len(), 17);
        assert!(grid.iter().all(|line| line["type"] == "line"));
        assert_eq!(labels["type"], "scatter");
        let names = labels["data"].as_array().expect("labels");
        assert_eq!(names.len(), 17);
        assert!(names.iter().all(|label| label["name"].is_string()));
    }

    #[test]
    fn with_title_changes_only_the_title_and_drops_the_aspect_ratio() {
        let base = SmithBase::new();
        let mut expected = base.value().clone();
        expected["title"]["text"] = Value::String("Smith Chart — S11, S22".to_string());
        expected["grid"]
            .as_object_mut()
            .expect("grid")
            .remove("axisAspectRatio");

        assert_eq!(base.with_title("Smith Chart — S11, S22"), expected);
    }

    #[test]
    fn the_template_round_trips_through_json() {
        let base = SmithBase::new();
        let text = serde_json::to_string(base.value()).expect("serialize");
        let parsed: Value = serde_json::from_str(&text).expect("parse");
        assert_eq!(&parsed, base.value());
    }

    #[test]
    fn new_returns_the_same_instance() {
        assert!(std::ptr::eq(SmithBase::new(), SmithBase::new()));
    }
}
