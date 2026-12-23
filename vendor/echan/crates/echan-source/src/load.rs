// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Source loading for `::: {.echarts}` blocks.
//!
//! Inline bodies and external JSON files are normalized to strict JSON before
//! they reach `echan-core`. Touchstone (`.sNp`) and IC-CAP MDM (`.mdm`) sources
//! are parsed and turned into option documents by `crate::touchstone` and
//! `crate::iccap`; Gnuplot sources are parsed by `crate::gnu`.

use std::path::Path;

use echan_model::{Diagnostic, Severity};

use crate::block::ChartBlock;
use crate::iccap;
use crate::touchstone::{self, MAX_PORTS, parse_touchstone, snp_ports};

/// Default cap for one external option document. Inline bodies are bounded
/// by the document itself.
pub const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;

/// Resource limits applied while loading a source.
#[derive(Clone, Copy, Debug)]
pub struct SourceLimits {
    pub max_bytes: u64,
}

impl Default for SourceLimits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_SOURCE_BYTES,
        }
    }
}

/// One block resolved to a strict option document.
#[derive(Clone, Debug)]
pub struct LoadedChart {
    pub spec: crate::block::BlockSpec,
    pub option_json: String,
    /// Non-fatal notes produced while loading (reserved for source-level
    /// notices; the current loader reports problems as errors instead).
    pub diagnostics: Vec<Diagnostic>,
}

/// Resolves a block to its option document.
///
/// `base_dir` is the directory of the Markdown document; an absolute
/// `external` path is used as-is. On failure the returned diagnostics
/// explain why the block cannot be rendered.
pub fn load_chart(
    document: &str,
    block: &ChartBlock,
    base_dir: &Path,
    limits: &SourceLimits,
) -> Result<LoadedChart, Vec<Diagnostic>> {
    let path = format!("block@{}", block.line);

    let Some(external) = block.attributes.get("external") else {
        let body = document
            .get(block.content_range.clone())
            .unwrap_or_default();
        let option_json = normalize(body).trim().to_string();
        validate_json(&option_json, &path)?;
        return Ok(LoadedChart {
            spec: block.spec,
            option_json,
            diagnostics: Vec::new(),
        });
    };

    let resolved = base_dir.join(external);
    let kind = source_kind(&resolved);

    let metadata = std::fs::metadata(&resolved).map_err(|error| {
        vec![Diagnostic::new(
            "source.file-not-found",
            Severity::Error,
            &path,
            format!("cannot open {}: {error}", resolved.display()),
        )]
    })?;
    if metadata.len() > limits.max_bytes {
        return Err(vec![Diagnostic::new(
            "source.too-large",
            Severity::Error,
            &path,
            format!(
                "{} is {} bytes; the limit is {} bytes",
                resolved.display(),
                metadata.len(),
                limits.max_bytes
            ),
        )]);
    }

    let text = std::fs::read_to_string(&resolved).map_err(|error| {
        vec![Diagnostic::new(
            "source.read-failed",
            Severity::Error,
            &path,
            format!("cannot read {}: {error}", resolved.display()),
        )]
    })?;

    if kind == SourceKind::Gnuplot {
        return load_gnu(&resolved, block, &text, limits, &path);
    }
    if kind == SourceKind::Touchstone {
        return load_touchstone(&resolved, external, block, &text, &path);
    }
    if kind == SourceKind::Mdm {
        return load_mdm(block, &text, &path);
    }

    let option_json = normalize(&text).trim().to_string();
    validate_json(&option_json, &path)?;

    Ok(LoadedChart {
        spec: block.spec,
        option_json,
        diagnostics: Vec::new(),
    })
}

/// Parses a `.sNp` source and builds its option document.
///
/// Parser and builder diagnostics are re-pathed to `block@line` so a caller
/// always knows which block produced them; a truncated tail stays a warning.
fn load_touchstone(
    resolved: &Path,
    external: &str,
    block: &ChartBlock,
    text: &str,
    path: &str,
) -> Result<LoadedChart, Vec<Diagnostic>> {
    let ports = snp_ports(resolved).ok_or_else(|| {
        vec![Diagnostic::new(
            "source.touchstone-ports",
            Severity::Error,
            path,
            format!(
                "cannot read the port count from {}; expected a .s1p to .s{MAX_PORTS}p extension",
                resolved.display()
            ),
        )]
    })?;

    let data = parse_touchstone(text, ports).map_err(|mut diagnostics| {
        re_path(&mut diagnostics, path);
        diagnostics
    })?;
    let generated = touchstone::build(block, external, &data).map_err(|mut diagnostics| {
        re_path(&mut diagnostics, path);
        diagnostics
    })?;

    let mut diagnostics = data.diagnostics;
    diagnostics.extend(generated.diagnostics);
    re_path(&mut diagnostics, path);

    Ok(LoadedChart {
        spec: block.spec,
        option_json: generated.option_json,
        diagnostics,
    })
}

/// Parses an `.mdm` source and builds its option document.
///
/// Builder diagnostics are re-pathed to `block@line`; non-fatal notes stay
/// attached to the chart.
pub fn load_mdm(
    block: &ChartBlock,
    text: &str,
    path: &str,
) -> Result<LoadedChart, Vec<Diagnostic>> {
    let generated = iccap::build(block, text).map_err(|mut diagnostics| {
        re_path(&mut diagnostics, path);
        diagnostics
    })?;

    let mut diagnostics = generated.diagnostics;
    re_path(&mut diagnostics, path);

    Ok(LoadedChart {
        spec: block.spec,
        option_json: generated.option_json,
        diagnostics,
    })
}

fn re_path(diagnostics: &mut [Diagnostic], path: &str) {
    for diagnostic in diagnostics {
        diagnostic.path = path.to_string();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceKind {
    Json,
    Touchstone,
    Gnuplot,
    Mdm,
}

fn source_kind(path: &Path) -> SourceKind {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "gnu" => SourceKind::Gnuplot,
        "mdm" => SourceKind::Mdm,
        _ => {
            if is_touchstone_extension(&extension) {
                SourceKind::Touchstone
            } else {
                SourceKind::Json
            }
        }
    }
}

fn is_touchstone_extension(extension: &str) -> bool {
    extension
        .strip_prefix('s')
        .and_then(|rest| rest.strip_suffix('p'))
        .is_some_and(|ports| !ports.is_empty() && ports.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Maps Pandoc typographic quotes back to ASCII and drops a leading BOM.
fn normalize(text: &str) -> String {
    text.trim_start_matches('\u{feff}')
        .chars()
        .map(|character| match character {
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            other => other,
        })
        .collect()
}

fn validate_json(text: &str, path: &str) -> Result<(), Vec<Diagnostic>> {
    serde_json::from_str::<serde_json::Value>(text)
        .map(|_| ())
        .map_err(|error| {
            vec![Diagnostic::new(
                "source.invalid-json",
                Severity::Error,
                path,
                format!("the option document is not valid JSON: {error}"),
            )]
        })
}

/// Parses a `.gnu` source and builds its option document.
fn load_gnu(
    resolved: &Path,
    block: &ChartBlock,
    text: &str,
    limits: &SourceLimits,
    path: &str,
) -> Result<LoadedChart, Vec<Diagnostic>> {
    let generated =
        crate::gnu::build(block, resolved, text, limits).map_err(|mut diagnostics| {
            re_path(&mut diagnostics, path);
            diagnostics
        })?;
    let mut diagnostics = generated.diagnostics;
    re_path(&mut diagnostics, path);
    Ok(LoadedChart {
        spec: block.spec,
        option_json: generated.option_json,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use echan_model::Severity;

    use super::{SourceLimits, load_chart};
    use crate::block::{BlockSpec, ChartBlock, scan_echarts_divs};

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sources")
    }

    fn load_document(name: &str) -> (String, Vec<ChartBlock>) {
        let document = std::fs::read_to_string(fixtures().join(name)).expect("fixture document");
        let scan = scan_echarts_divs(&document);
        assert!(scan.diagnostics.is_empty(), "{:#?}", scan.diagnostics);
        (document, scan.blocks)
    }

    fn first_block(name: &str) -> (String, ChartBlock) {
        let (document, mut blocks) = load_document(name);
        assert_eq!(blocks.len(), 1, "expected one block in {name}");
        (document, blocks.remove(0))
    }

    #[test]
    fn loads_an_inline_option_document() {
        let (document, block) = first_block("inline.md");
        let loaded =
            load_chart(&document, &block, &fixtures(), &SourceLimits::default()).expect("load");
        let value: serde_json::Value =
            serde_json::from_str(&loaded.option_json).expect("valid option JSON");
        let expected: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures().join("assets/line.json")).expect("line.json"),
        )
        .expect("fixture JSON");
        assert_eq!(value, expected);
        assert_eq!(loaded.spec, BlockSpec::default());
        assert!(loaded.diagnostics.is_empty());
    }

    #[test]
    fn loads_an_external_option_document() {
        let (document, block) = first_block("external.md");
        assert_eq!(block.line, 3);
        let loaded =
            load_chart(&document, &block, &fixtures(), &SourceLimits::default()).expect("load");
        let expected: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures().join("assets/line.json")).expect("line.json"),
        )
        .expect("fixture JSON");
        let value: serde_json::Value =
            serde_json::from_str(&loaded.option_json).expect("valid option JSON");
        assert_eq!(value, expected);
        assert_eq!(loaded.spec, BlockSpec::default());
    }

    #[test]
    fn loads_the_chart_inside_a_display_div() {
        let (document, block) = first_block("nested.md");
        let loaded =
            load_chart(&document, &block, &fixtures(), &SourceLimits::default()).expect("load");
        let value: serde_json::Value =
            serde_json::from_str(&loaded.option_json).expect("valid option JSON");
        assert_eq!(value["series"][0]["data"], serde_json::json!([1, 2]));
    }

    #[test]
    fn reports_a_missing_external_file() {
        let document = "::: {.echarts external=\"./assets/missing.json\"}\n:::\n";
        let scan = scan_echarts_divs(document);
        let error = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
        .expect_err("missing file");
        assert_eq!(error.len(), 1);
        assert_eq!(error[0].code, "source.file-not-found");
        assert_eq!(error[0].severity, Severity::Error);
        assert_eq!(error[0].path, "block@1");
        assert!(error[0].message.contains("missing.json"), "{error:?}");
    }

    #[test]
    fn a_missing_touchstone_file_is_reported() {
        let document = "::: {.echarts external=\"./assets/absent.s2p\" modes=\"S11_polar\"}\n:::\n";
        let scan = scan_echarts_divs(document);
        let error = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
        .expect_err("touchstone");
        assert_eq!(error[0].code, "source.file-not-found");
        assert_eq!(error[0].path, "block@1");
        assert!(error[0].message.contains("absent.s2p"), "{error:?}");
    }

    fn load_one(document: &str) -> Result<crate::load::LoadedChart, Vec<echan_model::Diagnostic>> {
        let scan = scan_echarts_divs(document);
        load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
    }

    fn option_of(loaded: &crate::load::LoadedChart) -> serde_json::Value {
        serde_json::from_str(&loaded.option_json).expect("valid option JSON")
    }

    #[test]
    fn loads_a_touchstone_block_as_smith_options() {
        let loaded = load_one(
            "::: {.echarts external=\"./sparams/sparams_magS21_dB.s2p\" modes=\"S11_smith\"}\n:::\n",
        )
        .expect("touchstone");
        assert_eq!(option_of(&loaded)["title"]["text"], "Smith Chart — S11");
        assert!(loaded.diagnostics.is_empty());
    }

    #[test]
    fn missing_modes_use_the_s2p_defaults() {
        let loaded = load_one("::: {.echarts external=\"./sparams/stability_demo_MA.s2p\"}\n:::\n")
            .expect("touchstone");
        assert_eq!(
            option_of(&loaded)["title"]["text"],
            "Magnitude S21, S11 vs frequency"
        );
    }

    #[test]
    fn stability_circles_without_freq_use_every_frequency() {
        let loaded = load_one(
            "::: {.echarts external=\"./sparams/stability_demo_MA.s2p\" modes=stab_circle_load}\n:::\n",
        )
        .expect("touchstone");
        let option = option_of(&loaded);
        let series = option["series"].as_array().expect("series");
        assert!(series.len() > 18);
        assert_eq!(option["title"]["text"], "Smith Chart — Stability circles");
    }

    #[test]
    fn an_unknown_mode_warns_and_keeps_the_chart() {
        let loaded = load_one(
            "::: {.echarts external=\"./sparams/sparams_magS21_dB.s2p\" modes=\"bogus,magS11_dB\"}\n:::\n",
        )
        .expect("touchstone");
        let warning = loaded
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "source.mode-unknown")
            .expect("unknown mode warning");
        assert_eq!(warning.severity, Severity::Warning);
        assert_eq!(warning.path, "block@1");
        assert_eq!(
            option_of(&loaded)["title"]["text"],
            "Magnitude S11 vs frequency"
        );
    }

    #[test]
    fn a_block_without_external_never_reads_touchstone() {
        let loaded = load_one("::: {.echarts modes=\"S11_smith\"}\n{\"series\": []}\n:::\n")
            .expect("inline body");
        assert_eq!(loaded.option_json, "{\"series\": []}");
        assert!(loaded.diagnostics.is_empty());
    }

    #[test]
    fn truncated_data_warns_and_still_renders() {
        let loaded =
            load_one("::: {.echarts external=\"./sparams/truncated.s2p\" modes=magS11}\n:::\n")
                .expect("touchstone");
        let warning = loaded
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "source.touchstone-truncated")
            .expect("truncation warning");
        assert_eq!(warning.severity, Severity::Warning);
        assert_eq!(warning.path, "block@1");
        assert!(
            !option_of(&loaded)["series"][0]["data"]
                .as_array()
                .expect("data")
                .is_empty()
        );
    }

    #[test]
    fn loads_a_gnuplot_block_as_options() {
        let (document, block) = {
            let document = std::fs::read_to_string(fixtures().join("blocks/gnu-polar.md"))
                .expect("block document");
            let scan = crate::block::scan_echarts_divs(&document);
            assert!(scan.diagnostics.is_empty());
            let block = scan.blocks.into_iter().next().expect("block");
            (document, block)
        };
        let base = fixtures().join("blocks");
        let loaded =
            load_chart(&document, &block, &base, &SourceLimits::default()).expect("gnuplot load");
        let option = option_of(&loaded);
        assert_eq!(option["angleAxis"]["max"], 180);
        assert_eq!(option["series"].as_array().map(Vec::len), Some(34));
    }

    #[test]
    fn missing_gnuplot_file_is_file_not_found() {
        let error = load_one("::: {.echarts external=\"./gnu/absent.gnu\"}\n:::\n")
            .expect_err("missing gnu");
        assert_eq!(error[0].code, "source.file-not-found");
        assert_eq!(error[0].path, "block@1");
    }

    #[test]
    fn gnuplot_block_attributes_other_than_external_are_ignored() {
        let loaded = load_one(
            "::: {.echarts width=600 title=\"x\" external=\"./gnu/fT_vs_ic_WE0_plot.gnu\"}\n:::\n",
        )
        .expect("gnuplot with extra attributes");
        let option = option_of(&loaded);
        assert!(
            option["series"]
                .as_array()
                .is_some_and(|series| !series.is_empty()),
            "expected series in {option}"
        );
    }

    #[test]
    fn a_bad_using_expression_is_reported_at_the_block() {
        let dir = std::env::temp_dir().join(format!("echan-gnu-using-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let script = dir.join("bad.gnu");
        std::fs::write(&script, "plot \"-\" using ($1+$2):2 with lines\n1 10\ne\n")
            .expect("bad script");
        let document = "::: {.echarts external=\"./bad.gnu\"}\n:::\n";
        let scan = scan_echarts_divs(document);
        let error = load_chart(document, &scan.blocks[0], &dir, &SourceLimits::default())
            .expect_err("bad using");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(error[0].code, "source.gnu-using");
        assert_eq!(error[0].path, "block@1");
    }

    #[test]
    fn loads_an_mdm_block_as_xy_options() {
        let loaded = load_one(
            "::: {.echarts external=\"./sparams/FO_high_vbe.mdm\" y=\"ic\" title=\"Ic(Vc)\" limit=5}\n:::\n",
        )
        .expect("mdm");
        assert_eq!(option_of(&loaded)["title"]["text"], "Ic(Vc)");
        assert!(loaded.diagnostics.is_empty());
    }

    #[test]
    fn a_missing_mdm_file_is_reported() {
        let document = "::: {.echarts external=\"./sparams/absent.mdm\" y=\"ic\"}\n:::\n";
        let scan = scan_echarts_divs(document);
        let error = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
        .expect_err("mdm missing");
        assert_eq!(error[0].code, "source.file-not-found");
        assert_eq!(error[0].path, "block@1");
        assert!(error[0].message.contains("absent.mdm"), "{error:?}");
    }

    #[test]
    fn an_mdm_error_is_re_pathed_to_the_block() {
        let error =
            load_one("::: {.echarts external=\"./sparams/FO_high_vbe.mdm\" y=\"nope\"}\n:::\n")
                .unwrap_err();
        assert_eq!(error[0].code, "source.mdm-y");
        assert_eq!(error[0].path, "block@1");
    }

    #[test]
    fn mdm_notes_are_re_pathed_to_the_block() {
        let loaded = load_one(
            "::: {.echarts external=\"./sparams/FO_high_vbe.mdm\" y=\"ic\" limit=abc}\n:::\n",
        )
        .expect("mdm");
        let note = loaded
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "source.mdm-limit")
            .expect("limit note");
        assert_eq!(note.path, "block@1");
    }

    #[test]
    fn normalizes_typographic_quotes_and_a_bom() {
        let document = "::: {.echarts}\n\u{feff}{\u{201c}series\u{201d}: []}\n:::\n";
        let scan = scan_echarts_divs(document);
        let loaded = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
        .expect("load");
        assert_eq!(loaded.option_json, "{\"series\": []}");
    }

    #[test]
    fn rejects_javascript_values_as_invalid_json() {
        let document = "::: {.echarts}\n{\"formatter\": function (value) { return value; }}\n:::\n";
        let scan = scan_echarts_divs(document);
        let error = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
        .expect_err("javascript");
        assert_eq!(error[0].code, "source.invalid-json");
        assert_eq!(error[0].severity, Severity::Error);
    }

    #[test]
    fn extension_matching_is_case_insensitive() {
        // `.S2P` is routed to the Touchstone loader, which reports the missing
        // file instead of trying to parse it as an option document.
        let document = "::: {.echarts external=\"./assets/absent.S2P\"}\n:::\n";
        let scan = scan_echarts_divs(document);
        let error = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )
        .expect_err("uppercase touchstone");
        assert_eq!(error[0].code, "source.file-not-found");
        assert!(error[0].message.contains("absent.S2P"), "{error:?}");
    }

    #[test]
    fn rejects_a_file_over_the_byte_cap() {
        let (document, block) = first_block("external.md");
        let limits = SourceLimits { max_bytes: 1 };
        let error = load_chart(&document, &block, &fixtures(), &limits).expect_err("too large");
        assert_eq!(error[0].code, "source.too-large");
        assert_eq!(error[0].severity, Severity::Error);
    }

    #[test]
    fn an_absolute_external_path_ignores_the_base_dir() {
        let absolute = fixtures().join("assets/line.json");
        let document = format!(
            "::: {{.echarts external=\"{}\"}}\n:::\n",
            absolute.display()
        );
        let scan = scan_echarts_divs(&document);
        let loaded = load_chart(
            &document,
            &scan.blocks[0],
            Path::new("/nonexistent"),
            &SourceLimits::default(),
        )
        .expect("absolute path");
        assert!(loaded.option_json.contains("\"xAxis\""));
    }
}
