// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Strict JSON ingestion, JSON-path validation, admission, and the string
//! formatter grammar.

pub mod admission;
pub mod formatter;
pub mod ingest;

pub use admission::{CAPABILITIES, Capability};
pub use formatter::{FormatterContext, Part, parse_formatter, render_formatter};
pub use ingest::{ParsedOption, parse_option};
