// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Fenced-block grammar for `echarts` code blocks and fenced divs.
//!
//! [`parse_fence_info`] reads ```` ```echarts ```` info strings; the div scanner
//! ([`scan_echarts_divs`]) reads Pandoc `::: {.echarts}` fences and feeds the
//! same [`BlockSpec`] from their attributes.

use std::ops::Range;

use echan_model::{Diagnostic, Severity};

use crate::attributes::Attributes;

/// Minimum fence length, in colons.
const MIN_FENCE_COLONS: usize = 3;
/// Leading indentation allowed before a fence line; four spaces is a code block.
const MAX_INDENT: usize = 3;

/// Requested canvas for one chart block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockSpec {
    pub width: f32,
    pub height: f32,
}

impl Default for BlockSpec {
    fn default() -> Self {
        Self {
            width: 800.0,
            height: 500.0,
        }
    }
}

/// Reads the info string of a fenced code block.
///
/// Returns `None` for every language other than `echarts` (case-insensitive),
/// and `Some(BlockSpec::default())` when the language matches but the optional
/// size is absent or outside the accepted range.
pub fn parse_fence_info(info: &str) -> Option<BlockSpec> {
    let mut tokens = info.split_whitespace();
    let language = tokens.next()?;
    if !language.eq_ignore_ascii_case("echarts") {
        return None;
    }
    Some(tokens.next().and_then(parse_size).unwrap_or_default())
}

fn parse_size(token: &str) -> Option<BlockSpec> {
    let (width, height) = token.split_once(['x', 'X'])?;
    // Sizes are whole pixels; a fractional or exponent form falls back to the
    // default rather than silently rounding to a different canvas.
    let width: u32 = width.parse().ok()?;
    let height: u32 = height.parse().ok()?;
    ((320..=4096).contains(&width) && (240..=4096).contains(&height)).then_some(BlockSpec {
        width: width as f32,
        height: height as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::{BlockSpec, parse_fence_info};

    #[test]
    fn defaults_when_only_the_language_is_present() {
        assert_eq!(parse_fence_info("echarts"), Some(BlockSpec::default()));
        assert_eq!(parse_fence_info(" ECharts "), Some(BlockSpec::default()));
    }

    #[test]
    fn reads_an_explicit_size() {
        assert_eq!(
            parse_fence_info("echarts 1000x600"),
            Some(BlockSpec {
                width: 1000.0,
                height: 600.0
            })
        );
        assert_eq!(
            parse_fence_info("echarts 640X480"),
            Some(BlockSpec {
                width: 640.0,
                height: 480.0
            })
        );
    }

    #[test]
    fn falls_back_to_the_default_for_bad_sizes() {
        assert_eq!(
            parse_fence_info("echarts 10000x10000"),
            Some(BlockSpec::default())
        );
        assert_eq!(parse_fence_info("echarts 0x0"), Some(BlockSpec::default()));
        assert_eq!(
            parse_fence_info("echarts 640.5x400"),
            Some(BlockSpec::default())
        );
        assert_eq!(parse_fence_info("echarts wide"), Some(BlockSpec::default()));
    }

    #[test]
    fn rejects_other_languages() {
        assert_eq!(parse_fence_info("mermaid"), None);
        assert_eq!(parse_fence_info(""), None);
        assert_eq!(parse_fence_info("echartsx"), None);
    }
}

/// A `{.echarts}` fenced div with byte offsets into the document.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartBlock {
    /// Opener line start .. closer line end (exclusive).
    pub range: Range<usize>,
    /// Body between the fences (empty for `external=` blocks).
    pub content_range: Range<usize>,
    /// 1-based opener line.
    pub line: usize,
    pub spec: BlockSpec,
    pub attributes: Attributes,
}

/// Result of one document scan.
#[derive(Debug, Default)]
pub struct DivScan {
    pub blocks: Vec<ChartBlock>,
    pub diagnostics: Vec<Diagnostic>,
}

struct OpenDiv {
    colons: usize,
    opener_start: usize,
    body_start: usize,
    chart: Option<OpenChart>,
}

struct OpenChart {
    line: usize,
    spec: BlockSpec,
    attributes: Attributes,
}

/// Scans Pandoc fenced divs and returns the `echarts` ones, in document order.
///
/// A fence is three or more colons with at most three leading spaces. A closer
/// must be at least as long as the opener it closes. An opener is recognized at
/// the document start, after a blank line, or after another fence line; fences
/// inside ``` / `~~~` code blocks are ignored. Malformed attributes and unusable
/// sizes produce warnings/info diagnostics instead of dropping the document.
pub fn scan_echarts_divs(source: &str) -> DivScan {
    let mut scan = DivScan::default();
    let mut stack: Vec<OpenDiv> = Vec::new();
    let mut code_fence: Option<(char, usize)> = None;
    let mut block_start = true;
    let mut offset = 0;
    let mut line_number = 0;

    while offset < source.len() {
        let rest = &source[offset..];
        let (raw, next) = match rest.find('\n') {
            Some(index) => (&rest[..index], offset + index + 1),
            None => (rest, source.len()),
        };
        line_number += 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let line_start = offset;

        if let Some((character, count, tail)) = code_fence_run(line) {
            match code_fence {
                Some((open_character, open_count)) => {
                    if character == open_character && count >= open_count && tail.trim().is_empty()
                    {
                        code_fence = None;
                        block_start = true;
                    }
                    offset = next;
                    continue;
                }
                None => {
                    // A backtick fence cannot carry a backtick in its info
                    // string: ` ```{...}``` ` is inline code, not a fence.
                    let valid = character == '~' || !tail.contains('`');
                    if valid && block_start {
                        code_fence = Some((character, count));
                        block_start = false;
                        offset = next;
                        continue;
                    }
                }
            }
        }

        if code_fence.is_some() {
            offset = next;
            continue;
        }

        let blank = line.trim().is_empty();
        let mut fence_line = false;
        let mut line_end = next;

        if let Some((colons, tail)) = div_fence(line) {
            if tail.trim().is_empty() {
                if let Some(open) = stack.pop_if(|open| open.colons <= colons) {
                    close_chart(open, line_start, next, &mut scan.blocks);
                    fence_line = true;
                }
            } else if starts_with_space(tail) && block_start {
                let opener_line = line_number;
                let mut attribute_text = tail.trim().to_string();
                let mut body_start = next;

                // Pandoc lets an attribute group span lines; keep reading until
                // the brace that opened on the fence line closes.
                while attribute_text.starts_with('{')
                    && brace_depth(&attribute_text) > 0
                    && body_start < source.len()
                {
                    let rest = &source[body_start..];
                    let (raw, following) = match rest.find('\n') {
                        Some(index) => (&rest[..index], body_start + index + 1),
                        None => (rest, source.len()),
                    };
                    line_number += 1;
                    let text = raw.strip_suffix('\r').unwrap_or(raw);
                    attribute_text.push(' ');
                    attribute_text.push_str(text.trim());
                    body_start = following;
                }

                let attributes =
                    parse_attributes(&attribute_text, opener_line, &mut scan.diagnostics);
                let chart = attributes
                    .filter(|attributes| attributes.has_class("echarts"))
                    .map(|attributes| OpenChart {
                        line: opener_line,
                        spec: spec_from_attributes(&attributes, opener_line, &mut scan.diagnostics),
                        attributes,
                    });
                // A malformed attribute group still opens a div: the nesting
                // stack must stay balanced even when no chart is produced.
                stack.push(OpenDiv {
                    colons,
                    opener_start: line_start,
                    body_start,
                    chart,
                });
                fence_line = true;
                line_end = body_start;
            }
        }

        block_start = blank || fence_line;
        offset = line_end;
    }

    for open in stack.drain(..) {
        let Some(chart) = open.chart else { continue };
        scan.diagnostics.push(Diagnostic::new(
            "source.div-unclosed",
            Severity::Warning,
            format!("block@{}", chart.line),
            format!(
                "fenced div opened at line {} has no closing fence; the rest of the document is used",
                chart.line
            ),
        ));
        scan.blocks.push(ChartBlock {
            range: open.opener_start..source.len(),
            content_range: open.body_start..source.len(),
            line: chart.line,
            spec: chart.spec,
            attributes: chart.attributes,
        });
    }

    scan.blocks.sort_by_key(|block| block.range.start);
    scan
}

fn close_chart(
    open: OpenDiv,
    closer_start: usize,
    closer_end: usize,
    blocks: &mut Vec<ChartBlock>,
) {
    let Some(chart) = open.chart else { return };
    blocks.push(ChartBlock {
        range: open.opener_start..closer_end,
        content_range: open.body_start..closer_start,
        line: chart.line,
        spec: chart.spec,
        attributes: chart.attributes,
    });
}

/// Splits a div fence line into its colon count and the text after the colons.
fn div_fence(line: &str) -> Option<(usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > MAX_INDENT {
        return None;
    }
    let rest = &line[indent..];
    let colons = rest
        .chars()
        .take_while(|character| *character == ':')
        .count();
    if colons < MIN_FENCE_COLONS {
        return None;
    }
    let tail = &rest[colons..];
    (tail.is_empty() || starts_with_space(tail)).then_some((colons, tail))
}

/// Recognizes a ``` / `~~~` code-fence line and returns its character, length,
/// and the text after the run.
fn code_fence_run(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > MAX_INDENT {
        return None;
    }
    let rest = &line[indent..];
    let character = rest.chars().next()?;
    if character != '`' && character != '~' {
        return None;
    }
    let count = rest
        .chars()
        .take_while(|candidate| *candidate == character)
        .count();
    (count >= MIN_FENCE_COLONS).then(|| (character, count, &rest[count..]))
}

fn starts_with_space(text: &str) -> bool {
    text.starts_with(' ') || text.starts_with('\t')
}

/// Net `{`/`}` depth of an attribute group, ignoring quoted braces.
fn brace_depth(text: &str) -> i32 {
    let mut depth = 0;
    let mut quote = None;
    for character in text.chars() {
        match quote {
            Some(open) if character == open => quote = None,
            Some(_) => {}
            None => match character {
                '"' | '\'' => quote = Some(character),
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            },
        }
    }
    depth
}

fn parse_attributes(
    tail: &str,
    line_number: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Attributes> {
    let path = format!("block@{line_number}");
    let text = if let Some(inner) = tail.strip_prefix('{') {
        match inner.strip_suffix('}') {
            Some(inner) => inner,
            None => {
                diagnostics.push(Diagnostic::new(
                    "source.div-attributes",
                    Severity::Warning,
                    path,
                    "attribute group has no closing brace; no chart is produced for this div",
                ));
                return None;
            }
        }
    } else {
        tail
    };
    match Attributes::parse(text) {
        Ok(attributes) => Some(attributes),
        Err(error) => {
            diagnostics.push(Diagnostic::new(
                "source.div-attributes",
                Severity::Warning,
                path,
                format!(
                    "{} (at attribute byte {}); no chart is produced for this div",
                    error.message, error.offset
                ),
            ));
            None
        }
    }
}

fn spec_from_attributes(
    attributes: &Attributes,
    line_number: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> BlockSpec {
    let mut spec = BlockSpec::default();
    if let Some(value) = attributes.get("width") {
        match dimension(value, 320, 4096) {
            Some(width) => spec.width = width as f32,
            None => diagnostics.push(size_fallback(line_number, "width", value, 800)),
        }
    }
    if let Some(value) = attributes.get("height") {
        match dimension(value, 240, 4096) {
            Some(height) => spec.height = height as f32,
            None => diagnostics.push(size_fallback(line_number, "height", value, 500)),
        }
    }
    spec
}

fn dimension(value: &str, minimum: u32, maximum: u32) -> Option<u32> {
    let lowered = value.trim().to_ascii_lowercase();
    let digits = lowered.strip_suffix("px").unwrap_or(&lowered);
    let pixels: u32 = digits.parse().ok()?;
    (minimum..=maximum).contains(&pixels).then_some(pixels)
}

fn size_fallback(line_number: usize, key: &str, value: &str, default: u32) -> Diagnostic {
    Diagnostic::new(
        "source.div-size",
        Severity::Info,
        format!("block@{line_number}"),
        format!("{key}=\"{value}\" is not a usable pixel size; using {default}"),
    )
}

#[cfg(test)]
mod div_tests {
    use super::{BlockSpec, ChartBlock, scan_echarts_divs};

    fn only_block(source: &str) -> ChartBlock {
        let scan = scan_echarts_divs(source);
        assert_eq!(
            scan.blocks.len(),
            1,
            "expected exactly one block in {source:?}; got {:#?}",
            scan.blocks
        );
        assert!(
            scan.diagnostics.is_empty(),
            "unexpected diagnostics for {source:?}: {:#?}",
            scan.diagnostics
        );
        scan.blocks.into_iter().next().expect("one block")
    }

    #[test]
    fn scans_a_simple_chart_div() {
        let source = "::: {.echarts}\n{}\n:::\n";
        let block = only_block(source);
        assert_eq!(block.range, 0..source.len());
        assert_eq!(&source[block.content_range.clone()], "{}\n");
        assert_eq!(block.line, 1);
        assert_eq!(block.spec, BlockSpec::default());
        assert!(block.attributes.has_class("echarts"));
    }

    #[test]
    fn scans_a_longer_fence_with_an_external_option() {
        let source = ":::: {.echarts external=\"./a.json\"}\n::::";
        let block = only_block(source);
        assert_eq!(block.range, 0..source.len());
        assert!(block.content_range.is_empty());
        assert_eq!(&source[block.content_range.clone()], "");
        assert_eq!(block.attributes.get("external"), Some("./a.json"));
        assert_eq!(block.spec, BlockSpec::default());
    }

    #[test]
    fn ignores_an_enclosing_non_chart_div() {
        let source = ":::: {.bg-black}\n::: {.echarts}\n{}\n:::\n::::\n";
        let block = only_block(source);
        assert_eq!(&source[block.range.clone()], "::: {.echarts}\n{}\n:::\n");
        assert_eq!(&source[block.content_range.clone()], "{}\n");
        assert_eq!(block.line, 2);
    }

    #[test]
    fn accepts_a_bare_class_and_rejects_other_classes() {
        let block = only_block("::: echarts\n{}\n:::\n");
        assert!(block.attributes.has_class("echarts"));

        assert!(scan_echarts_divs("::: {.mermaid}\n:::\n").blocks.is_empty());
    }

    #[test]
    fn a_short_closer_does_not_close_the_div() {
        let source = ":::: {.echarts}\n{}\n:::\n";
        let scan = scan_echarts_divs(source);
        assert_eq!(scan.blocks.len(), 1, "blocks: {:#?}", scan.blocks);
        let block = &scan.blocks[0];
        assert_eq!(block.range, 0..source.len());
        assert_eq!(&source[block.content_range.clone()], "{}\n:::\n");
        assert_eq!(scan.diagnostics.len(), 1, "{:#?}", scan.diagnostics);
        let diagnostic = &scan.diagnostics[0];
        assert_eq!(diagnostic.code, "source.div-unclosed");
        assert_eq!(diagnostic.severity, echan_model::Severity::Warning);
    }

    #[test]
    fn ignores_div_fences_inside_code_fences() {
        assert!(scan_echarts_divs("```\n:::\n```\n").blocks.is_empty());
        assert!(
            scan_echarts_divs("~~~\n::: {.echarts}\n~~~\n")
                .blocks
                .is_empty()
        );

        // A code fence inside the div body must not close the div.
        let source = "::: {.echarts}\n```\n:::\n```\n:::\n";
        let block = only_block(source);
        assert_eq!(&source[block.content_range.clone()], "```\n:::\n```\n");
        assert_eq!(block.range, 0..source.len());
    }

    #[test]
    fn ignores_div_openers_that_are_not_at_a_block_start() {
        assert!(
            scan_echarts_divs("text\n::: {.echarts}\n")
                .blocks
                .is_empty()
        );
        // A fence after paragraph text is a paragraph continuation, not a div.
        assert!(
            scan_echarts_divs("text\n::: {.echarts}\n{}\n:::\n:::\n")
                .blocks
                .is_empty()
        );
    }

    #[test]
    fn honours_the_three_space_indent_limit() {
        let source = "   ::: {.echarts}\n   {}\n   :::\n";
        let block = only_block(source);
        assert_eq!(&source[block.range.clone()], source);
        assert_eq!(&source[block.content_range.clone()], "   {}\n");

        assert!(
            scan_echarts_divs("    ::: {.echarts}\n{}\n    :::\n")
                .blocks
                .is_empty()
        );
    }

    #[test]
    fn allows_trailing_spaces_after_the_closing_colons() {
        let source = "::: {.echarts}\n{}\n:::   \n";
        let block = only_block(source);
        assert_eq!(block.range, 0..source.len());
    }

    #[test]
    fn handles_crlf_line_endings() {
        let source = "::: {.echarts}\r\n{}\r\n:::\r\n";
        let block = only_block(source);
        assert_eq!(&source[block.content_range.clone()], "{}\r\n");
        assert_eq!(block.range, 0..source.len());
    }

    #[test]
    fn reads_attribute_groups_that_span_lines() {
        let source = "::: {.echarts width=640\n  height=480}\n{}\n:::\n";
        let block = only_block(source);
        assert_eq!(
            block.spec,
            BlockSpec {
                width: 640.0,
                height: 480.0
            }
        );
        assert_eq!(&source[block.content_range.clone()], "{}\n");
    }

    #[test]
    fn a_fence_with_backticks_in_its_info_is_inline_code() {
        // ` ```{x}``` ` is inline code, so it must not swallow the next div.
        let source = "```{x}```\n\n::: {.echarts}\n{}\n:::\n";
        let block = only_block(source);
        assert_eq!(block.line, 3);
        assert_eq!(&source[block.content_range.clone()], "{}\n");
    }

    #[test]
    fn an_opener_may_follow_a_closer_or_an_opener() {
        let after_closer = "::: {.note}\n:::\n::: {.echarts}\n{}\n:::\n";
        let block = only_block(after_closer);
        assert_eq!(block.line, 3);
        assert_eq!(&after_closer[block.content_range.clone()], "{}\n");

        let after_opener = "::: {.note}\n::: {.echarts}\n{}\n:::\n:::\n";
        let block = only_block(after_opener);
        assert_eq!(block.line, 2);
        assert_eq!(&after_opener[block.content_range.clone()], "{}\n");

        let after_code_fence = "```\nx\n```\n::: {.echarts}\n{}\n:::\n";
        let block = only_block(after_code_fence);
        assert_eq!(block.line, 4);
    }

    #[test]
    fn reports_malformed_attributes_without_producing_a_chart() {
        let source = "::: {.echarts width=\"640}\n{}\n:::\n";
        let scan = scan_echarts_divs(source);
        assert!(scan.blocks.is_empty(), "blocks: {:#?}", scan.blocks);
        assert_eq!(scan.diagnostics.len(), 1, "{:#?}", scan.diagnostics);
        let diagnostic = &scan.diagnostics[0];
        assert_eq!(diagnostic.code, "source.div-attributes");
        assert_eq!(diagnostic.severity, echan_model::Severity::Warning);
        assert_eq!(diagnostic.path, "block@1");
    }

    #[test]
    fn reads_pixel_sizes_from_attributes() {
        let block = only_block("::: {.echarts width=640 height=\"500px\"}\n{}\n:::\n");
        assert_eq!(
            block.spec,
            BlockSpec {
                width: 640.0,
                height: 500.0
            }
        );

        let block = only_block("::: {.echarts width=\"1200px\"}\n{}\n:::\n");
        assert_eq!(
            block.spec,
            BlockSpec {
                width: 1200.0,
                height: 500.0
            }
        );
    }

    #[test]
    fn falls_back_to_the_default_for_unusable_sizes() {
        let source = "::: {.echarts width=50% height=10000}\n{}\n:::\n";
        let scan = scan_echarts_divs(source);
        assert_eq!(scan.blocks.len(), 1);
        assert_eq!(scan.blocks[0].spec, BlockSpec::default());
        assert_eq!(scan.diagnostics.len(), 2, "{:#?}", scan.diagnostics);
        for diagnostic in &scan.diagnostics {
            assert_eq!(diagnostic.code, "source.div-size");
            assert_eq!(diagnostic.severity, echan_model::Severity::Info);
            assert_eq!(diagnostic.path, "block@1");
        }
    }
}
