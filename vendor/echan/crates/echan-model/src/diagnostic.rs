// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Diagnostics carry a stable code, a JSON path, a severity, and (for admitted
//! features that are not implemented yet) the planned phase.

use std::fmt;

/// Severity of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Informational note; never fails a strict run.
    Info,
    /// The chart still renders, but part of the input was ignored or rejected.
    Warning,
    /// The document cannot be rendered as requested.
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Planned delivery phase for an admitted-but-unimplemented feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    P0,
    P1,
    P2,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::P0 => "P0",
            Phase::P1 => "P1",
            Phase::P2 => "P2",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A single diagnostic tied to a JSON path such as `series[0].markLine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub path: String,
    pub message: String,
    pub phase: Option<Phase>,
}

impl Diagnostic {
    pub fn new(
        code: impl Into<String>,
        severity: Severity,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            path: path.into(),
            message: message.into(),
            phase: None,
        }
    }

    pub fn info(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new("info", Severity::Info, path, message)
    }

    pub fn warning(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new("warning", Severity::Warning, path, message)
    }

    pub fn error(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new("error", Severity::Error, path, message)
    }

    /// An admitted-namespace feature that this milestone does not render yet.
    pub fn unsupported(path: impl Into<String>, feature: impl Into<String>, phase: Phase) -> Self {
        Self {
            code: "unsupported-feature".to_string(),
            severity: Severity::Warning,
            path: path.into(),
            message: format!(
                "{} is not rendered yet; planned for {}",
                feature.into(),
                phase.as_str()
            ),
            phase: Some(phase),
        }
    }

    /// A JavaScript function value (or a stringified one) that the JSON-only
    /// contract cannot evaluate.
    pub fn js_formatter(path: impl Into<String>) -> Self {
        Self {
            code: "js-formatter-rejected".to_string(),
            severity: Severity::Warning,
            path: path.into(),
            message: "JavaScript formatter rejected; the chart renders with default formatting"
                .to_string(),
            phase: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = code.into();
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.path, self.severity, self.message)?;
        if let Some(phase) = self.phase {
            write!(f, " ({phase})")?;
        }
        Ok(())
    }
}
