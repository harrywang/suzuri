// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Option document → canonical SVG for the Suzuri preview.
//!
//! The adapter is deliberately thin: theme selection, interactive limits, and
//! one `Renderer::render` call. Layout and painting stay in echan.

use std::fmt;

use echan::{
    Diagnostic, OperationControl, RenderError, RenderRequest, RenderTarget, Renderer,
    ResourceLimits, Theme, Viewport,
};

use crate::block::BlockSpec;

/// Preview appearance, mapped to echan's light and dark themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    fn theme(self) -> Theme {
        match self {
            Appearance::Light => Theme::light(),
            Appearance::Dark => Theme::dark(),
        }
    }
}

/// A rendered chart block, ready for the host to rasterize.
#[derive(Debug, Clone)]
pub struct RenderedBlock {
    pub svg: String,
    pub width: f32,
    pub height: f32,
    pub diagnostics: Vec<Diagnostic>,
}

/// Fatal failure of one block.
#[derive(Debug, Clone)]
pub enum BlockError {
    Render(RenderError),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockError::Render(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Renders one fenced `echarts` block to SVG.
pub fn render_block(
    option_json: &str,
    spec: BlockSpec,
    appearance: Appearance,
    control: &OperationControl,
) -> Result<RenderedBlock, BlockError> {
    let mut theme = appearance.theme();
    // The preview supplies its own background; a themed canvas would paint a
    // dark rectangle over it.
    theme.background = "transparent".to_string();

    let renderer = Renderer::new(theme).with_limits(ResourceLimits::interactive());
    let request = RenderRequest::new(option_json)
        .with_viewport(Viewport::new(spec.width.into(), spec.height.into()))
        .with_control(control.clone())
        .with_target(RenderTarget::Svg);
    let output = renderer.render(&request).map_err(BlockError::Render)?;
    let svg = output
        .svg()
        .ok_or_else(|| BlockError::Render(RenderError::Painter("SVG output missing".to_string())))?
        .to_string();

    Ok(RenderedBlock {
        svg,
        width: spec.width,
        height: spec.height,
        diagnostics: output.diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Appearance, BlockError, render_block};
    use crate::block::BlockSpec;
    use echan::{OperationControl, Severity};
    use echan_source::SourceLimits;

    use crate::{load_chart, scan_echarts_divs};

    const LINE: &str = r#"{"xAxis":{"type":"category","data":["A","B"]},
"yAxis":{"type":"value"},"series":[{"type":"line","data":[1,2]}]}"#;

    #[test]
    fn renders_a_deterministic_svg() {
        let spec = BlockSpec {
            width: 640.0,
            height: 400.0,
        };
        let control = OperationControl::default();
        let first = render_block(LINE, spec, Appearance::Light, &control).expect("render");
        let second = render_block(LINE, spec, Appearance::Light, &control).expect("render");
        assert_eq!(first.svg, second.svg);
        assert_eq!((first.width, first.height), (640.0, 400.0));
        assert!(first.svg.contains(r#"width="640""#));
        assert!(!first.svg.contains("<script"));
    }

    #[test]
    fn dark_appearance_has_a_transparent_background() {
        let spec = BlockSpec::default();
        let control = OperationControl::default();
        let block = render_block(LINE, spec, Appearance::Dark, &control).expect("render");
        assert!(!block.svg.contains("#100C2A"));
    }

    #[test]
    fn rejects_malformed_json() {
        let error = render_block(
            "{",
            BlockSpec::default(),
            Appearance::Light,
            &OperationControl::default(),
        )
        .expect_err("malformed JSON must fail");
        assert!(matches!(
            error,
            BlockError::Render(echan::RenderError::Invalid(_))
        ));
    }

    #[test]
    fn keeps_rendering_when_a_formatter_is_rejected() {
        let option = r#"{"xAxis":{"type":"category","data":["A"],"axisLabel":{"formatter":"function (v) { return v; }"}},
"yAxis":{"type":"value"},"series":[{"type":"line","data":[1]}]}"#;
        let block = render_block(
            option,
            BlockSpec::default(),
            Appearance::Light,
            &OperationControl::default(),
        )
        .expect("render");
        assert!(
            block
                .diagnostics
                .iter()
                .any(|d| d.code == "js-formatter-rejected")
        );
        assert!(block.svg.contains("<svg"));
    }

    #[test]
    fn renders_a_matrix_grid_block() {
        // The preview path must reach the matrix coordinate system: grids bind
        // to a matrix cell by `coord` and their axes by id.
        let option = r#"{
            "matrix": { "x": { "data": ["a", "b"] }, "y": { "data": ["c", "d"] } },
            "grid": { "id": "g", "coordinateSystem": "matrix", "coord": ["a", "c"] },
            "xAxis": { "type": "category", "id": "xg", "gridId": "g", "data": ["a", "b"] },
            "yAxis": { "type": "value", "id": "yg", "gridId": "g", "min": 0, "max": 10 },
            "series": [{ "type": "line", "xAxisId": "xg", "yAxisId": "yg", "data": [1, 9] }]
        }"#;
        let block = render_block(
            option,
            BlockSpec {
                width: 800.0,
                height: 500.0,
            },
            Appearance::Light,
            &OperationControl::default(),
        )
        .expect("matrix render");
        assert!(block.svg.contains("<svg"));
        assert!(block.svg.contains(">a<"));
        assert!(
            block
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.code != "unknown-key")
        );
    }

    #[test]
    fn honours_cancellation() {
        // `OperationControl::default()` carries no flag, so `cancel()` is a
        // no-op; the caller must own a shared flag.
        let control = OperationControl::with_cancel_flag(std::sync::Arc::new(
            std::sync::atomic::AtomicBool::new(false),
        ));
        control.cancel();
        let error = render_block(LINE, BlockSpec::default(), Appearance::Light, &control)
            .expect_err("cancelled control must stop the render");
        assert!(matches!(
            error,
            BlockError::Render(echan::RenderError::Operation(_))
        ));
    }

    #[test]
    fn reports_a_chart_above_the_interactive_caps() {
        let series = (0..65)
            .map(|_| r#"{"type":"line","data":[1]}"#)
            .collect::<Vec<_>>()
            .join(",");
        let option = format!(
            r#"{{"xAxis":{{"type":"category","data":["A"]}},"yAxis":{{"type":"value"}},"series":[{series}]}}"#
        );
        let error = render_block(
            &option,
            BlockSpec::default(),
            Appearance::Light,
            &OperationControl::default(),
        )
        .expect_err("65 series exceed the interactive cap");
        assert!(matches!(
            error,
            BlockError::Render(echan::RenderError::Invalid(_))
        ));
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sources")
    }

    fn render_document(name: &str) -> super::RenderedBlock {
        let document = std::fs::read_to_string(fixtures().join(name)).expect("fixture document");
        render_text(&document)
    }

    fn render_text(document: &str) -> super::RenderedBlock {
        render_text_result(document).expect("load and render")
    }

    fn render_text_result(document: &str) -> Result<super::RenderedBlock, Vec<echan::Diagnostic>> {
        let scan = scan_echarts_divs(document);
        assert!(scan.diagnostics.is_empty(), "{:#?}", scan.diagnostics);
        assert_eq!(scan.blocks.len(), 1, "expected exactly one block");
        let loaded = load_chart(
            document,
            &scan.blocks[0],
            &fixtures(),
            &SourceLimits::default(),
        )?;
        Ok(render_block(
            &loaded.option_json,
            loaded.spec,
            Appearance::Light,
            &OperationControl::default(),
        )
        .expect("render"))
    }

    /// An attribute name that starts with `on` is an event handler; the SVG
    /// must never carry one. Names are checked where they end (whitespace,
    /// `=`, quote, or `>`), so no separator can hide an attribute.
    fn assert_no_event_attributes(svg: &str) {
        fn check(name: &str) {
            assert!(
                !(name.len() > 2 && name.starts_with("on")),
                "event attribute `{name}` in SVG"
            );
        }

        let lowered = svg.to_ascii_lowercase();
        let bytes = lowered.as_bytes();
        let mut index = 0;
        let mut in_tag = false;
        let mut quote: Option<u8> = None;
        let mut name_start: Option<usize> = None;
        while index < bytes.len() {
            let byte = bytes[index];
            if let Some(open) = quote {
                if byte == open {
                    quote = None;
                }
                index += 1;
                continue;
            }
            if in_tag {
                match byte {
                    b'"' | b'\'' => {
                        if let Some(start) = name_start.take() {
                            check(&lowered[start..index]);
                        }
                        quote = Some(byte);
                    }
                    b'>' => {
                        if let Some(start) = name_start.take() {
                            check(&lowered[start..index]);
                        }
                        in_tag = false;
                    }
                    b'=' => {
                        if let Some(start) = name_start.take() {
                            check(&lowered[start..index]);
                        }
                    }
                    _ if byte.is_ascii_whitespace() => {
                        if let Some(start) = name_start.take() {
                            check(&lowered[start..index]);
                        }
                    }
                    _ => {
                        if name_start.is_none() {
                            name_start = Some(index);
                        }
                    }
                }
            } else if byte == b'<' {
                in_tag = true;
                name_start = None;
            }
            index += 1;
        }
    }

    #[test]
    fn event_attribute_scan_ignores_ordinary_attributes() {
        assert_no_event_attributes(
            "<svg width=\"1\" font-family=\"sans-serif\"><path d=\"M0 0\"/></svg>",
        );
    }

    #[test]
    #[should_panic(expected = "event attribute `onclick`")]
    fn event_attribute_scan_sees_a_newline_separated_handler() {
        assert_no_event_attributes("<svg\n onclick=\"alert(1)\"></svg>");
    }

    #[test]
    fn renders_an_inline_div_block() {
        let block = render_document("inline.md");
        let option =
            std::fs::read_to_string(fixtures().join("assets/line.json")).expect("line.json");
        let direct = render_block(
            &option,
            BlockSpec::default(),
            Appearance::Light,
            &OperationControl::default(),
        )
        .expect("render");
        assert_eq!(block.svg, direct.svg);
        assert!(!block.svg.is_empty());
        assert!(!block.svg.contains("<script"));
        assert_no_event_attributes(&block.svg);
    }

    #[test]
    fn renders_an_external_div_block_identically_to_inline() {
        assert_eq!(
            render_document("external.md").svg,
            render_document("inline.md").svg
        );
    }

    #[test]
    fn renders_the_chart_inside_a_display_div() {
        let block = render_document("nested.md");
        assert!(block.svg.contains("<svg"));
        assert!(block.svg.contains(">a<"));
        assert_no_event_attributes(&block.svg);
    }

    #[test]
    fn a_missing_touchstone_source_yields_a_diagnostic_and_no_svg() {
        let document = "::: {.echarts external=\"./assets/absent.s2p\" modes=\"S11_polar\"}\n:::\n";
        let diagnostics =
            render_text_result(document).expect_err("no SVG for a missing .s2p source");
        assert_eq!(diagnostics[0].code, "source.file-not-found");
        assert_eq!(diagnostics[0].severity, Severity::Error);
        assert!(diagnostics[0].message.contains("absent.s2p"));
    }

    #[test]
    fn a_rejected_javascript_formatter_still_renders_with_a_diagnostic() {
        let block = render_document("formatter.md");
        assert!(block.svg.contains("<svg"));
        assert!(
            block
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "js-formatter-rejected")
        );
    }
}
