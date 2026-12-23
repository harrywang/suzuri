// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Typed ECharts option model, theme values, diagnostics, and resource limits.
//!
//! The model is deliberately a *subset* of the ECharts 6.0.0 option contract.
//! Unknown keys are preserved per struct so `echan-core` can report them with a
//! JSON path instead of silently dropping user data.

pub mod diagnostic;
pub mod limits;
pub mod option;
pub mod theme;

pub use diagnostic::{Diagnostic, Phase, Severity};
pub use limits::{OperationControl, OperationError, ResourceLimits};
pub use option::*;
pub use theme::Theme;
