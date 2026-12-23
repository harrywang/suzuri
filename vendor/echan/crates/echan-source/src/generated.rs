// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! The option-document type produced by every source builder.

use echan_model::Diagnostic;

/// One generated chart.
#[derive(Clone, Debug)]
pub struct Generated {
    pub option_json: String,
    /// Non-fatal notes (dropped modes, truncated data, …).
    pub diagnostics: Vec<Diagnostic>,
}

#[cfg(test)]
mod tests {
    use super::Generated;

    #[test]
    fn generated_carries_the_document_and_its_notes() {
        let generated = Generated {
            option_json: "{}".to_string(),
            diagnostics: Vec::new(),
        };
        assert_eq!(generated.option_json, "{}");
        assert!(generated.diagnostics.is_empty());
    }
}
