// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Histogram gnuplot builder.
//!
//! Semantics mirror the Lua filter's histogram branch
//! (`../mars-doc/md2slides/lua/echarts.lua`: detector plus
//! `build_histogram_json`). The population values come from the histogram
//! clause's column 1; `xrange`/`yrange` and `logscale` are not applied.
//! The static document is built by [`crate::iccap::histogram::build`], so the
//! JS-only `custom`/`graphic` layers never appear in the output.

use echan_model::{Diagnostic, Severity};
use serde_json::Value;

use crate::gnu::data::{self, DataContext};
use crate::gnu::script::Script;
use crate::iccap::histogram::HistogramLabels;

pub(crate) fn build(
    script: &Script,
    context: &DataContext<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Value, Diagnostic> {
    let plot = script.plot.as_ref().ok_or_else(|| {
        Diagnostic::new(
            "source.gnu-parse",
            Severity::Error,
            "gnu",
            "no plot command in the script",
        )
    })?;

    let hist_index = plot
        .clauses
        .iter()
        .position(|clause| {
            let raw = clause.raw.to_ascii_lowercase();
            raw.contains("smooth frequency") && raw.contains("boxes")
        })
        .ok_or_else(|| {
            Diagnostic::new(
                "source.gnu-histogram",
                Severity::Error,
                "gnu",
                "no histogram clause (`smooth frequency` with `boxes`) in the plot command",
            )
        })?;

    let hist_title = plot.clauses[hist_index]
        .title
        .as_deref()
        .filter(|title| !title.is_empty())
        .unwrap_or("");

    let gauss_index = plot.clauses.iter().position(|clause| {
        let raw = clause.raw.to_ascii_lowercase();
        raw.contains("using") && raw.contains("gauss(")
    });
    let gauss = gauss_index.is_some();
    let gauss_title = gauss_index
        .map(|index| {
            plot.clauses[index]
                .title
                .as_deref()
                .filter(|title| !title.is_empty())
                .unwrap_or("")
        })
        .unwrap_or("");

    let blocks = context.blocks_for(hist_index, diagnostics)?;
    let values: Vec<f64> = data::rows_of(&blocks)
        .filter_map(|row| row.first().copied().flatten())
        .filter(|value| value.is_finite())
        .collect();

    if values.len() < 2 {
        return Err(Diagnostic::new(
            "source.gnu-histogram",
            Severity::Error,
            "gnu",
            format!(
                "histogram clause `{}` has fewer than two column-1 values",
                hist_index + 1
            ),
        ));
    }

    let title = if script.title.is_empty() {
        None
    } else {
        Some(script.title.as_str())
    };
    let labels = HistogramLabels {
        x_label: script.xlabel.as_str(),
        y_label: script.ylabel.as_str(),
        title,
        histogram_title: hist_title,
        gauss_title,
        gauss,
    };
    Ok(crate::iccap::histogram::build(&values, &labels))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::build;
    use crate::block::scan_echarts_divs;
    use crate::gnu::data::DataContext;
    use crate::gnu::script;
    use crate::load::SourceLimits;
    use crate::test_support::semantic_eq;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    fn build_inline_result(text: &str) -> Result<Value, echan_model::Diagnostic> {
        let (script, mut diagnostics) = script::parse(text).expect("parse script");
        let limits = SourceLimits::default();
        let path = Path::new("/tmp/t.gnu");
        let ctx =
            DataContext::new(&script, path, text, &limits, &mut diagnostics).expect("context");
        build(&script, &ctx, &mut diagnostics)
    }

    fn build_inline(text: &str) -> (Value, Vec<echan_model::Diagnostic>) {
        let (script, mut diagnostics) = script::parse(text).expect("parse script");
        let limits = SourceLimits::default();
        let path = Path::new("/tmp/t.gnu");
        let ctx =
            DataContext::new(&script, path, text, &limits, &mut diagnostics).expect("context");
        let value = build(&script, &ctx, &mut diagnostics).expect("build histogram");
        (value, diagnostics)
    }

    fn golden(stem: &str) -> Value {
        let fixtures = fixtures_dir();
        let md = std::fs::read_to_string(fixtures.join(format!("sources/blocks/{stem}.md")))
            .expect("md");
        let scan = scan_echarts_divs(&md);
        let block = &scan.blocks[0];
        let external = block.attributes.get("external").expect("external");
        let script_path = fixtures.join("sources/blocks").join(external);
        let text = std::fs::read_to_string(&script_path).expect("script");
        let generated = crate::gnu::build(block, &script_path, &text, &SourceLimits::default())
            .expect("gnu build");
        assert!(
            generated
                .diagnostics
                .iter()
                .all(|d| d.severity != echan_model::Severity::Error),
            "{:?}",
            generated.diagnostics
        );
        assert!(
            generated
                .diagnostics
                .iter()
                .all(|d| d.code != "source.gnu-using"),
            "{:?}",
            generated.diagnostics
        );
        let expected: Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures.join(format!("p1/{stem}.json"))).unwrap(),
        )
        .unwrap();
        let actual: Value = serde_json::from_str(&generated.option_json).unwrap();
        semantic_eq(&actual, &expected, stem);
        actual
    }

    #[test]
    fn gnu_histogram_matches_golden() {
        golden("gnu-histogram");
    }

    #[test]
    fn gnu_gaussian_matches_golden() {
        golden("gnu-gaussian");
    }

    #[test]
    fn clause_titles_become_legend_and_series_names() {
        let (value, diagnostics) = build_inline(
            "set xlabel \"Values (X)\"\n\
             set ylabel \"Probability Density\"\n\
             plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes title \"Hist\", \
             \"-\" using (gauss($1,0,1)) with points title \"Pop\"\n\
             -2\n-1\n0\n1\n2\n3\ne\n-1\n0\n1\ne\n",
        );
        assert!(
            diagnostics.iter().all(|d| d.code != "source.gnu-using"),
            "{diagnostics:?}"
        );
        assert_eq!(value["legend"][0]["data"][0]["name"], "Hist");
        assert_eq!(value["legend"][0]["data"][1]["name"], "Pop");
        assert_eq!(value["series"][0]["name"], "Hist");
        assert!(
            value["series"]
                .as_array()
                .unwrap()
                .iter()
                .any(|series| series["name"] == "Pop"),
            "{value:?}"
        );
    }

    #[test]
    fn missing_clause_titles_use_defaults() {
        let (value, _) = build_inline(
            "plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes, \
             \"-\" using (gauss($1,0,1)) with points\n\
             -2\n-1\n0\n1\n2\n3\ne\n-1\n0\n1\ne\n",
        );
        assert_eq!(
            value["legend"][0]["data"][0]["name"],
            "Normalized Histogram"
        );
        assert_eq!(value["legend"][0]["data"][1]["name"], "Population Points");
        assert_eq!(value["series"][0]["name"], "Normalized Histogram");
        assert!(
            value["series"]
                .as_array()
                .unwrap()
                .iter()
                .any(|series| series["name"] == "Population Points"),
            "{value:?}"
        );
    }

    #[test]
    fn fewer_than_two_values_is_a_histogram_error() {
        let error = build_inline_result(
            "plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes\n1\ne\n",
        )
        .expect_err("one value");
        assert_eq!(error.code, "source.gnu-histogram");
        assert_eq!(error.severity, echan_model::Severity::Error);

        let error = build_inline_result(
            "plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes\ne\n",
        )
        .expect_err("zero values");
        assert_eq!(error.code, "source.gnu-histogram");
    }

    #[test]
    fn bin_using_is_accepted_without_a_using_diagnostic() {
        let (value, diagnostics) = build_inline(
            "plot \"-\" using (bin($1,w)):(amp) smooth frequency with boxes\n\
             -1\n0\n1\n2\ne\n",
        );
        assert_eq!(value["series"][0]["type"], "bar");
        assert!(
            diagnostics.iter().all(|d| d.code != "source.gnu-using"),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn ranges_and_logscale_are_ignored() {
        let without = build_inline(
            "plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes\n\
             -2\n-1\n0\n1\n2\n3\ne\n",
        )
        .0;
        let with = build_inline(
            "set xrange [0:1]\nset yrange [0:1]\nset logscale y\n\
             plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes\n\
             -2\n-1\n0\n1\n2\n3\ne\n",
        )
        .0;
        assert_eq!(with, without);
    }

    #[test]
    fn output_has_no_forbidden_markers() {
        let (plain, _) = build_inline(
            "plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes\n\
             -2\n-1\n0\n1\n2\n3\ne\n",
        );
        let (gauss, _) = build_inline(
            "plot \"-\" using (bin($1,width)):(amplitude) smooth frequency with boxes, \
             \"-\" using (gauss($1,0,1)) with points\n\
             -2\n-1\n0\n1\n2\n3\ne\n-1\n0\n1\ne\n",
        );
        for value in [&plain, &gauss] {
            let serialized = serde_json::to_string(value).expect("serialize");
            for marker in [
                "_gnu_type",
                "_hist_params",
                "custom",
                "renderItem",
                "graphic",
                "function(",
            ] {
                assert!(!serialized.contains(marker), "{marker} in {serialized}");
            }
        }
    }
}
