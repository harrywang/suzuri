// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! The facade must expose the types an embedder needs without a second crate.
//!
//! This is an integration test so it only sees the public API: a private
//! `use` inside `lib.rs` would make the same assertions pass while the types
//! stay unreachable for consumers.

#[test]
fn facade_reexports_the_consumer_types() {
    let theme: echan::Theme = echan::Theme::light();
    let control = echan::OperationControl::default();
    assert!(control.check().is_ok());
    let limits = echan::ResourceLimits::interactive();
    assert_eq!(limits.max_series, 64);
    let diagnostic = echan::Diagnostic::js_formatter(".series[0].label.formatter");
    assert_eq!(diagnostic.severity, echan::Severity::Warning);
    assert_eq!(theme.name, "light");
}
