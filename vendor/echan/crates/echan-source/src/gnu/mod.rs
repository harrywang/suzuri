// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Gnuplot `.gnu` source ingestion.
//!
//! The script parser is in [`script`], plot clauses in [`clause`], and data
//! blocks in [`data`]. Branch builders live in [`xy`], [`polar`], [`smith`]
//! and [`histogram`]; [`style`] resolves gnuplot colours and markers.

pub(crate) mod clause;
pub(crate) mod data;
mod histogram;
mod polar;
pub(crate) mod script;
mod smith;
mod style;
mod xy;

use std::path::Path;

use echan_model::{Diagnostic, Severity};

use crate::block::ChartBlock;
use crate::gnu::data::DataContext;
use crate::load::SourceLimits;
use crate::touchstone::Generated;

/// Builds an ECharts option document from one gnuplot script.
///
/// The block parameter is kept for loader parity with the other source
/// builders; gnuplot ignores block attributes (the loader resolves the
/// external path and shared canvas).
///
/// Branch detection follows the plan priority: Smith (`lu(t) =` definition) >
/// Polar (`set polar`) > Histogram (`smooth frequency` + `boxes`) > XY.
pub(crate) fn build(
    _block: &ChartBlock,
    script_path: &Path,
    text: &str,
    limits: &SourceLimits,
) -> Result<Generated, Vec<Diagnostic>> {
    let (script, mut diagnostics) = script::parse(text).map_err(|d| vec![d])?;

    if script.splot {
        return Err(with_diagnostics(
            diagnostics,
            Diagnostic::new(
                "source.gnu-unsupported",
                Severity::Error,
                "gnu",
                "3D splot is not supported",
            ),
        ));
    }

    if script.plot.is_none() {
        return Err(with_diagnostics(
            diagnostics,
            Diagnostic::new(
                "source.gnu-parse",
                Severity::Error,
                "gnu",
                "no plot command in the script",
            ),
        ));
    }

    // The `MAX_GNU_CLAUSES` cap is enforced once, while parsing the `plot`
    // command (`gnu/script.rs`), so the plot clauses are already bounded here.
    let context = match DataContext::new(&script, script_path, text, limits, &mut diagnostics) {
        Ok(context) => context,
        Err(error) => return Err(with_diagnostics(diagnostics, error)),
    };

    let branch = detect_branch(text, &script);
    let value = match branch {
        Branch::Polar => polar::build(&script, &context, &mut diagnostics)
            .map_err(|error| with_diagnostics(std::mem::take(&mut diagnostics), error))?,
        Branch::Smith => smith::build(&script, &context, &mut diagnostics)
            .map_err(|error| with_diagnostics(std::mem::take(&mut diagnostics), error))?,
        Branch::Histogram => histogram::build(&script, &context, &mut diagnostics)
            .map_err(|error| with_diagnostics(std::mem::take(&mut diagnostics), error))?,
        Branch::Xy => xy::build(&script, &context, &mut diagnostics)
            .map_err(|error| with_diagnostics(std::mem::take(&mut diagnostics), error))?,
    };

    let option_json = serde_json::to_string(&value).map_err(|error| {
        with_diagnostics(
            std::mem::take(&mut diagnostics),
            Diagnostic::new(
                "source.gnu-json",
                Severity::Error,
                "gnu",
                format!("cannot serialize gnuplot option: {error}"),
            ),
        )
    })?;

    Ok(Generated {
        option_json,
        diagnostics,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    Smith,
    Polar,
    Histogram,
    Xy,
}

fn detect_branch(text: &str, script: &script::Script) -> Branch {
    // Smith: a `lu(t) =` function definition (Lua `gnu_build_smith` trigger).
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let has_lu = normalized.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("lu(t)") && trimmed["lu(t)".len()..].trim_start().starts_with('=')
    });
    if has_lu {
        return Branch::Smith;
    }
    if script.polar {
        return Branch::Polar;
    }
    if let Some(plot) = script.plot.as_ref() {
        let histogram = plot.clauses.iter().any(|clause| {
            let raw = clause.raw.to_ascii_lowercase();
            raw.contains("smooth frequency") && raw.contains("boxes")
        });
        if histogram {
            return Branch::Histogram;
        }
    }
    Branch::Xy
}

fn with_diagnostics(mut diagnostics: Vec<Diagnostic>, error: Diagnostic) -> Vec<Diagnostic> {
    diagnostics.push(error);
    diagnostics
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    fn block_path(file: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/sources/blocks")
            .join(file)
    }

    #[test]
    fn double_build_is_byte_identical_for_each_branch() {
        for file in [
            "gnu-xy.md",
            "gnu-polar.md",
            "gnu-smith.md",
            "gnu-histogram.md",
        ] {
            let document = std::fs::read_to_string(block_path(file)).expect("block");
            let scan = crate::block::scan_echarts_divs(&document);
            let block = scan.blocks.into_iter().next().expect("block");
            let base = block_path(file).parent().expect("dir").to_path_buf();
            let loaded = crate::load::load_chart(
                &document,
                &block,
                &base,
                &crate::load::SourceLimits::default(),
            )
            .expect("load");
            let again = crate::load::load_chart(
                &document,
                &block,
                &base,
                &crate::load::SourceLimits::default(),
            )
            .expect("load again");
            assert_eq!(loaded.option_json, again.option_json, "{file}");
        }
    }
}
