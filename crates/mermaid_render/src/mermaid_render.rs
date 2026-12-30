//! Render Mermaid diagrams to raster-safe SVG using the editor's colors and font.

mod render;

use anyhow::Result;
use gpui::Hsla;
use merman::theme::{Appearance, ThemeCompiler, ThemeSelection};

pub use render::render_to_svg;

#[derive(Debug, Clone)]
pub struct MermaidTheme {
    pub dark_mode: bool,
    pub font_family: String,
    pub background: Hsla,
    pub surface: Hsla,
    pub container: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub warning: Hsla,
    pub error: Hsla,
    pub accents: [Hsla; 8],
}

// SUZURI: begin. macOS substitutes PingFang for Chinese text, and recent versions store its
// outlines only in Apple's private `hvgl` table. usvg measures such a font but draws nothing,
// so labels came out blank. GPUI passes the families after the first one it finds to CoreText
// as preferred fallbacks, so naming a font with ordinary outlines avoids PingFang. It follows
// `sans-serif` so that it never becomes the font of Latin text.
const DRAWABLE_CHINESE_FONT: Option<&str> = if cfg!(target_os = "macos") {
    Some("Hiragino Sans GB")
} else {
    None
};

impl MermaidTheme {
    pub(crate) fn font_stack(&self) -> String {
        match DRAWABLE_CHINESE_FONT {
            Some(font) => format!("{}, sans-serif, {font}", self.font_family),
            None => self.font_family.clone(),
        }
    }

    /// The accents that have a hue. They come from the theme's cursor colors, and Suzuri's
    /// first cursor is near-black (near-white in the dark theme), which as a node fill reads
    /// as a solid block. A theme with only gray accents keeps them.
    fn diagram_accents(&self) -> [Hsla; 8] {
        const MIN_SATURATION: f32 = 0.1;
        let mut accents = self
            .accents
            .iter()
            .copied()
            .filter(|accent| accent.s >= MIN_SATURATION)
            .cycle();
        self.accents.map(|accent| accents.next().unwrap_or(accent))
    }
}
// SUZURI: end

impl MermaidTheme {
    fn selection(&self) -> Result<ThemeSelection> {
        let appearance = if self.dark_mode {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        // Theme v2 accepts up to eight family names, each at most 64 characters.
        let mut fonts: Vec<_> = self
            .font_family
            .split(',')
            .map(|name| name.trim().trim_matches(['"', '\'']))
            .filter(|name| {
                !name.is_empty()
                    && name.chars().count() <= 64
                    && !name.chars().any(char::is_control)
            })
            // SUZURI: one fewer than upstream, leaving room for DRAWABLE_CHINESE_FONT.
            .take(6)
            .collect();
        if fonts.is_empty() {
            fonts.push("system-ui");
        }
        fonts.push("sans-serif");
        // SUZURI: see DRAWABLE_CHINESE_FONT.
        fonts.extend(DRAWABLE_CHINESE_FONT);
        // SUZURI: see `diagram_accents`.
        let accents = self.diagram_accents();

        let document = serde_json::json!({
            "schema_version": 2,
            "seed": {
                "canvas": self.background,
                "surface": self.surface,
                "ink": self.text,
                "accent": accents[0],
                "warn": self.warning,
                "danger": self.error,
            },
            "roles": {
                "surface.node": self.surface,
                "surface.container": self.container,
                "stroke.border": self.border,
                "text.primary": self.text,
            },
            "typography": {
                "sans": fonts,
                "code_family": "sans",
                // Preserve Zed's label size and heading weight; Theme v2 defaults to 14px and 600.
                "base_size_px": 16,
                "title_weight": 700,
            },
            "form": { "edge_label_bg": "canvas" },
            "appearances": {
                (appearance.as_str()): {
                    "data": { "ink": accents, "fill": accents, "fill_ink": "auto" },
                },
            },
            "overrides": [{
                // SUZURI: only the families Mermaid itself colors. Upstream also colors the nodes
                // of flowchart, state, block and architecture diagrams by their order in the
                // source, which in a note reads as if the colors meant something.
                "families": ["mindmap", "kanban"],
                "node_ordinal_palette": true,
            }],
        });
        let theme = ThemeCompiler::new()
            // Keep the editor's series fills, but let Merman adjust low-contrast strokes.
            // For example, Ayu Light's yellow is only 1.89:1 against its canvas.
            .with_auto_fix_contrast(true)
            .compile(&serde_json::from_value(document)?, Some(appearance))?;
        Ok(ThemeSelection::compiled(theme))
    }
}

/// Light editor palette for renderer tests.
#[cfg(any(test, feature = "test-support"))]
impl Default for MermaidTheme {
    fn default() -> Self {
        use gpui::rgb;
        Self {
            dark_mode: false,
            font_family: "IBM Plex Sans".to_string(),
            background: rgb(0xffffff).into(),
            surface: rgb(0xf8fafc).into(),
            container: rgb(0xf1f5f9).into(),
            border: rgb(0x94a3b8).into(),
            text: rgb(0x0f172a).into(),
            warning: rgb(0xb45309).into(),
            error: rgb(0xdc2626).into(),
            accents: [
                0x2563eb, 0x7c3aed, 0x0891b2, 0xb45309, 0x059669, 0xdb2777, 0x475569, 0xdc2626,
            ]
            .map(|color| rgb(color).into()),
        }
    }
}

/// Creates a renderer with the same bundled fonts as the diagram fixtures.
#[cfg(feature = "test-support")]
pub fn test_svg_renderer(
    platform: std::sync::Arc<dyn gpui::PlatformTextSystem>,
) -> gpui::SvgRenderer {
    use std::sync::Arc;

    let text_system = Arc::new(gpui::TextSystem::new(platform));
    text_system
        .add_fonts(vec![
            include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf")
                .as_slice()
                .into(),
            include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf")
                .as_slice()
                .into(),
        ])
        .expect("failed to register diagram fonts");
    gpui::SvgRenderer::new(Arc::new(()), text_system)
}

#[cfg(test)]
fn svg_renderer() -> gpui::SvgRenderer {
    test_svg_renderer(gpui_platform::current_text_system())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn parse_svg(svg: &str) -> usvg::Tree {
        // usvg drops text nodes when it cannot resolve a font. CI need not have
        // the font requested by the test theme installed system-wide.
        let mut db = usvg::fontdb::Database::new();
        db.load_font_data(
            include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf").to_vec(),
        );
        db.load_font_data(
            include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf").to_vec(),
        );
        db.set_sans_serif_family("IBM Plex Sans");
        let font_resolver = usvg::FontdbResolver::new(move || db);
        let resolvers = usvg::Resolvers {
            font: &font_resolver,
            ..usvg::Resolvers::default()
        };
        usvg::Tree::from_str(svg, &usvg::Options::default(), &resolvers)
            .expect("SVG parsing failed")
    }

    #[test]
    fn mermaid_diagram_with_mixed_weight_combining_marks_does_not_panic() {
        let zalgo = "Ne\u{0301}\u{0302}\u{0303}\u{0304}\u{0306}\u{0307}\u{0308}\u{030a}d";
        let source = format!("flowchart TD\n  A[\"**{zalgo}** {zalgo}\"]");
        let svg = render_to_svg(&source, &MermaidTheme::default(), &svg_renderer())
            .expect("mermaid diagram should render to SVG");
        parse_svg(&svg);
    }

    /// An ER diagram whose attribute-block tokens begin with a multibyte
    /// UTF-8 character (e.g. CJK type/field names) must not panic while the
    /// lexer probes for the two-character `PK`/`FK`/`UK` keys.
    #[test]
    fn er_multibyte_attribute_does_not_crash() {
        let source = "erDiagram\n顧客 {\n  文字列 名前\n}";
        let _ = render_to_svg(source, &MermaidTheme::default(), &svg_renderer());
    }

    /// A flowchart with mutually nested subgraphs (`A` contains `B` and `B`
    /// contains `A`) is an invalid containment cycle. Rendering it must return
    /// gracefully rather than overflowing the stack and aborting the process.
    #[test]
    fn cyclic_subgraphs_do_not_crash() {
        let source = "flowchart TD\n  subgraph A\n    B\n  end\n  subgraph B\n    A\n  end";
        let result = render_to_svg(source, &MermaidTheme::default(), &svg_renderer());
        if let Err(err) = result {
            let message = format!("{err:#}");
            assert!(
                message.contains("cycle"),
                "expected a cycle-related error, got: {message}"
            );
        }
    }

    // SUZURI: begin. Tests for DRAWABLE_CHINESE_FONT and `diagram_accents`.
    #[cfg(target_os = "macos")]
    #[test]
    fn suzuri_chinese_labels_are_drawn() {
        let renderer = svg_renderer();
        for font_family in ["IBM Plex Sans", ".ZedSans", "system-ui"] {
            let theme = MermaidTheme {
                font_family: font_family.to_string(),
                ..MermaidTheme::default()
            };
            for source in [
                "flowchart TD\n  A[学生] --> B",
                "flowchart TD\n  A -->|学生| B",
                "sequenceDiagram\n  A->>B: 学生",
                "classDiagram\n  class 学生",
            ] {
                let svg = render_to_svg(source, &theme, &renderer).expect("render failed");
                assert!(svg.contains("学生"), "label is missing: {svg}");
                let pixels = |svg: &str| {
                    let image = renderer
                        .render_single_frame(svg.as_bytes(), 1.0)
                        .expect("rasterizing failed");
                    image.as_bytes(0).expect("image has no frame").to_vec()
                };
                assert!(
                    pixels(&svg) != pixels(&svg.replace("学生", "")),
                    "the label is not drawn in {font_family}: {source}"
                );
            }
        }
    }

    #[test]
    fn suzuri_gray_accents_do_not_fill_nodes() {
        let mut theme = MermaidTheme::default();
        let blue = theme.accents[1];
        theme.accents[0] = gpui::rgb(0x202020).into();
        let accents = theme.diagram_accents();
        assert_eq!(accents[0], blue);
        assert_eq!(accents[7], blue);

        let svg = render_to_svg(
            "mindmap\n  root((Root))\n    First\n    Second",
            &theme,
            &svg_renderer(),
        )
        .expect("render failed");
        assert!(!svg.contains("fill:#202020"), "got: {svg}");

        theme.accents = [gpui::rgb(0x202020).into(); 8];
        assert_eq!(theme.diagram_accents(), theme.accents);
    }

    #[test]
    fn suzuri_flowchart_nodes_share_one_fill_unless_styled() {
        let theme = MermaidTheme::default();
        let node_fills = |source: &str| -> Vec<String> {
            let svg = render_to_svg(source, &theme, &svg_renderer()).expect("render failed");
            let document = usvg::roxmltree::Document::parse(&svg).expect("invalid SVG");
            document
                .descendants()
                .filter(|node| {
                    node.has_tag_name("rect")
                        && node
                            .attribute("class")
                            .is_some_and(|class| class.contains("label-container"))
                })
                .map(|node| {
                    let style = node.attribute("style").unwrap_or_default();
                    style
                        .split(';')
                        .filter_map(|entry| entry.split_once(':'))
                        .find(|(property, _)| property.trim() == "fill")
                        .map(|(_, fill)| fill.trim().to_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        };

        let source = "flowchart TD\n  A --> B --> C";
        let fills = node_fills(source);
        assert_eq!(fills.len(), 3);
        assert!(fills.iter().all(|fill| *fill == fills[0]), "{fills:?}");

        let styled = node_fills(&format!("{source}\n  style B fill:#abcdef"));
        assert!(styled[1].contains("#abcdef"), "{styled:?}");
        assert_eq!((&styled[0], &styled[2]), (&fills[0], &fills[2]));
    }
    // SUZURI: end
}
