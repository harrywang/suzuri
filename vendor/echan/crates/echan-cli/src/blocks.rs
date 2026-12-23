// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Markdown documents and their `::: {.echarts}` blocks.
//!
//! The CLI resolves every block up front so `blocks` can report the whole
//! document and `render`/`lint` can select one by index. External files are
//! resolved relative to the Markdown file, never to the process working
//! directory.

use std::path::{Path, PathBuf};

use echan_model::Diagnostic;
use echan_source::{ChartBlock, LoadedChart, SourceLimits, load_chart, scan_echarts_divs};

/// Extensions treated as Markdown documents.
pub(crate) const DOCUMENT_EXTENSIONS: [&str; 5] = ["md", "markdown", "mdown", "mkd", "qmd"];

/// Human-readable extension list for error messages.
pub(crate) fn document_extensions() -> &'static str {
    ".md, .markdown, .mdown, .mkd, .qmd"
}

/// Whether `path` carries a Markdown extension (case-insensitive).
pub(crate) fn is_document(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            DOCUMENT_EXTENSIONS
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

/// One chart block plus the result of resolving its option document.
#[derive(Clone, Debug)]
pub(crate) struct BlockEntry {
    pub block: ChartBlock,
    pub loaded: Result<LoadedChart, Vec<Diagnostic>>,
}

/// A scanned document: its chart blocks and the scanner's diagnostics.
#[derive(Clone, Debug)]
pub(crate) struct DocumentScan {
    pub entries: Vec<BlockEntry>,
    /// Scanner diagnostics in document order (`source.div-*`).
    pub diagnostics: Vec<Diagnostic>,
}

impl DocumentScan {
    /// Diagnostics that belong to one block: scanner warnings plus load notes.
    pub(crate) fn diagnostics_for<'a>(&'a self, entry: &'a BlockEntry) -> Vec<&'a Diagnostic> {
        let path = format!("block@{}", entry.block.line);
        let scanned = self
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.path == path);
        let loaded = match &entry.loaded {
            Ok(loaded) => &loaded.diagnostics[..],
            Err(diagnostics) => &diagnostics[..],
        };
        scanned.chain(loaded).collect()
    }
}

/// Scans `text` and loads every block's option document.
pub(crate) fn load_document(input: &Path, text: &str) -> Result<DocumentScan, String> {
    let scan = scan_echarts_divs(text);
    let base_dir = input
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let limits = SourceLimits::default();
    let entries = scan
        .blocks
        .iter()
        .map(|block| BlockEntry {
            block: block.clone(),
            loaded: load_chart(text, block, base_dir, &limits),
        })
        .collect();
    Ok(DocumentScan {
        entries,
        diagnostics: scan.diagnostics,
    })
}

/// Selects one block by zero-based index, naming the count on failure.
pub(crate) fn select_block(entries: Vec<BlockEntry>, index: usize) -> Result<BlockEntry, String> {
    let count = entries.len();
    if count == 0 {
        return Err("the document contains no `::: {.echarts}` blocks".to_string());
    }
    if index >= count {
        return Err(format!(
            "block index {index} is out of range; the document contains {count} echarts \
             block(s) (valid indexes: 0..{})",
            count - 1
        ));
    }
    Ok(entries
        .into_iter()
        .nth(index)
        .expect("index checked against the length"))
}

/// Error message for a document rendered without `--block`.
pub(crate) fn missing_block_message(input: &Path, count: usize) -> String {
    if count == 0 {
        format!("{} contains no `::: {{.echarts}}` blocks", input.display())
    } else {
        format!(
            "{} contains {count} echarts block(s); pass --block N (valid indexes: 0..{})",
            input.display(),
            count - 1
        )
    }
}

/// `inline` or the block's external path, for the `blocks` listing.
pub(crate) fn describe_source(block: &ChartBlock) -> String {
    block
        .attributes
        .get("external")
        .map_or_else(|| "inline".to_string(), str::to_string)
}

/// Default output next to the document: `<stem>.block-<N>.<ext>`.
pub(crate) fn block_output_path(input: &Path, index: usize, extension: &str) -> PathBuf {
    let stem = input
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("chart");
    input.with_file_name(format!("{stem}.block-{index}.{extension}"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        block_output_path, describe_source, is_document, load_document, missing_block_message,
        select_block,
    };

    fn fixtures() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sources")
    }

    fn only_renderable(name: &str) -> (super::DocumentScan, super::BlockEntry) {
        let path = fixtures().join(name);
        let text = std::fs::read_to_string(&path).expect("fixture document");
        let scan = load_document(&path, &text).expect("scan");
        assert!(scan.diagnostics.is_empty(), "{:#?}", scan.diagnostics);
        let entry = select_block(scan.entries.clone(), 0).expect("first block");
        (scan, entry)
    }

    #[test]
    fn recognizes_markdown_extensions_case_insensitively() {
        for name in ["a.md", "a.MD", "a.markdown", "a.mdown", "a.mkd", "a.qmd"] {
            assert!(is_document(Path::new(name)), "{name}");
        }
        for name in ["a.json", "a.svg", "a", "a.mdx", "a.txt"] {
            assert!(!is_document(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn rejects_an_index_out_of_range_and_names_the_count() {
        let (_, _) = only_renderable("external.md");
        let path = fixtures().join("external.md");
        let text = std::fs::read_to_string(&path).expect("fixture document");
        let scan = load_document(&path, &text).expect("scan");
        let error = select_block(scan.entries, 7).expect_err("out of range");
        assert!(error.contains("contains 1 echarts block"), "{error}");
        assert!(error.contains("0..0"), "{error}");
    }

    #[test]
    fn an_empty_document_has_no_selectable_block() {
        let scan = load_document(Path::new("empty.md"), "# Nothing\n").expect("scan");
        assert!(scan.entries.is_empty());
        let error = select_block(scan.entries, 0).expect_err("no blocks");
        assert!(error.contains("no `::: {.echarts}` blocks"), "{error}");
    }

    #[test]
    fn missing_block_message_names_the_count() {
        let message = missing_block_message(Path::new("deck.md"), 3);
        assert!(message.contains("3 echarts block(s)"), "{message}");
        assert!(message.contains("0..2"), "{message}");
    }

    #[test]
    fn loads_the_external_document_relative_to_the_document() {
        let (scan, entry) = only_renderable("external.md");
        let loaded = entry.loaded.as_ref().expect("external JSON");
        assert_eq!(describe_source(&entry.block), "./assets/line.json");
        assert_eq!(loaded.spec.width, 800.0);
        assert_eq!(loaded.spec.height, 500.0);
        assert!(scan.diagnostics_for(&entry).is_empty());
    }

    #[test]
    fn a_missing_external_file_is_an_error_naming_the_block_line() {
        let path = fixtures().join("broken.md");
        let text = ":::: {.echarts external=\"./assets/missing.json\"}\n::::\n";
        let scan = load_document(&path, text).expect("scan");
        let entry = select_block(scan.entries, 0).expect("first block");
        let error = entry.loaded.expect_err("missing file");
        assert_eq!(error[0].code, "source.file-not-found");
        assert_eq!(error[0].path, "block@1");
        assert!(error[0].message.contains("missing.json"), "{error:?}");
    }

    #[test]
    fn scanner_warnings_are_attached_to_their_block() {
        let scan = load_document(
            Path::new("warned.md"),
            "::: {.echarts width=\"wide\"}\n{\"series\":[]}\n:::\n",
        )
        .expect("scan");
        let entry = select_block(scan.entries.clone(), 0).expect("first block");
        let diagnostics = scan.diagnostics_for(&entry);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "source.div-size"),
            "{diagnostics:#?}"
        );
    }

    #[test]
    fn default_output_sits_next_to_the_document() {
        let path = block_output_path(Path::new("slides/deck.md"), 3, "svg");
        assert_eq!(path, Path::new("slides/deck.block-3.svg"));
    }

    #[test]
    fn inline_documents_have_an_inline_source() {
        let (_, entry) = only_renderable("inline.md");
        assert_eq!(describe_source(&entry.block), "inline");
    }
}
