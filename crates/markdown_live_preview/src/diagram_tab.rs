//! Opens a rendered Mermaid diagram in its own tab (#208).
//!
//! The diagram is rasterized to a PNG under Suzuri's temp directory and opened
//! in the image viewer, which already zooms (pinch, Cmd/Ctrl+scroll, bindable
//! actions) and pans by dragging. Reusing it keeps the vendor `markdown`
//! crate, which draws the inline diagram, untouched.

use std::path::Path;

use anyhow::{Context as _, Result};
use editor::Editor;
use gpui::{App, AppContext as _, SharedString, SvgRenderer, TaskExt as _, WeakEntity, Window};
use settings::Settings as _;
use theme::ActiveTheme as _;
use theme_settings::ThemeSettings;

/// The raster's scale over the diagram's natural size, so zooming the image
/// viewer in stays sharp.
const DIAGRAM_SCALE: f32 = 3.0;
/// Longest side, in pixels, a diagram is rasterized at. Keeps a very large
/// diagram from allocating hundreds of megabytes.
const MAX_DIAGRAM_SIDE: f32 = 8192.0;

/// The diagram source of the first fenced ` ```mermaid ` block in `markdown`,
/// which is what the vendor renderer draws in its place.
pub(crate) fn mermaid_diagram_source(markdown: &str) -> Option<SharedString> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

    let mut body: Option<String> = None;
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if info.split_whitespace().next() == Some("mermaid") =>
            {
                body = Some(String::new());
            }
            Event::Text(text) => {
                if let Some(body) = body.as_mut() {
                    body.push_str(&text);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(body) = body.take()
                    && !body.trim().is_empty()
                {
                    return Some(body.trim_end_matches('\n').to_string().into());
                }
            }
            _ => {}
        }
    }
    None
}

/// Rasterizes `diagram` and opens it in the image viewer. `line` is the
/// diagram's 1-based line in the note, which names the file so that opening the
/// same diagram again replaces it, and the open tab reloads.
pub(crate) fn open_diagram_in_tab(
    editor: &WeakEntity<Editor>,
    diagram: SharedString,
    line: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((workspace, project, note_name)) = editor
        .read_with(cx, |editor, cx| {
            let note_name = editor
                .buffer()
                .read(cx)
                .as_singleton()
                .and_then(|buffer| {
                    let file = buffer.read(cx).file()?;
                    Some(file.path().file_stem()?.to_string())
                })
                .unwrap_or_else(|| "Untitled".to_string());
            Some((editor.workspace()?, editor.project()?.clone(), note_name))
        })
        .ok()
        .flatten()
    else {
        return;
    };

    if !project.read(cx).is_local() {
        workspace.update(cx, |workspace, cx| {
            workspace.show_toast(
                workspace::Toast::new(
                    workspace::notifications::NotificationId::Named(
                        "markdown-live-preview-diagram".into(),
                    ),
                    "Opening a diagram in its own tab works only in a local project.",
                )
                .autohide(),
                cx,
            );
        });
        return;
    }

    let theme = mermaid_theme(cx);
    let svg_renderer = cx.svg_renderer();
    let path = paths::temp_dir()
        .join("diagrams")
        .join(diagram_file_name(&note_name, line));
    let workspace = workspace.downgrade();
    window
        .spawn(cx, async move |cx| {
            let written = cx
                .background_spawn({
                    let path = path.clone();
                    async move { write_diagram_png(&diagram, &theme, &svg_renderer, &path) }
                })
                .await;
            if let Err(error) = written {
                workspace.update(cx, |workspace, cx| {
                    workspace.show_toast(
                        workspace::Toast::new(
                            workspace::notifications::NotificationId::Named(
                                "markdown-live-preview-diagram".into(),
                            ),
                            format!("Couldn\u{2019}t render the diagram: {error:#}"),
                        )
                        .autohide(),
                        cx,
                    );
                })?;
                return Err(error);
            }
            workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.open_abs_path(path, workspace::OpenOptions::default(), window, cx)
                })?
                .await?;
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
}

fn diagram_file_name(note_name: &str, line: u32) -> String {
    let note_name: String = note_name
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' => '-',
            character => character,
        })
        .collect();
    format!("{note_name} diagram at line {line}.png")
}

pub(crate) fn write_diagram_png(
    diagram: &str,
    theme: &mermaid_render::MermaidTheme,
    svg_renderer: &SvgRenderer,
    path: &Path,
) -> Result<()> {
    let svg = mermaid_render::render_to_svg(diagram, theme, svg_renderer)?;
    let tree = svg_renderer
        .parse_svg(svg.as_bytes())
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    // `render_parsed` doubles any scale factor for smoothness, so 0.5 is the
    // natural size. Measuring there first keeps the final raster in bounds.
    let natural = svg_renderer
        .render_parsed(&tree, 0.5)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .size(0);
    let longest_side = natural.width.0.max(natural.height.0).max(1) as f32;
    let scale = DIAGRAM_SCALE.min(MAX_DIAGRAM_SIDE / longest_side);
    let image = svg_renderer
        .render_parsed(&tree, scale / 2.0)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let size = image.size(0);
    let mut pixels = image
        .as_bytes(0)
        .context("the diagram rendered no pixels")?
        .to_vec();
    // The image viewer draws a checkerboard behind transparency, so the
    // diagram is flattened onto the editor background it is drawn for.
    let background = gpui::Rgba::from(theme.background);
    let background = [background.r, background.g, background.b].map(|channel| channel * 255.0);
    for pixel in pixels.chunks_exact_mut(4) {
        // gpui stores frames as BGRA with straight alpha.
        pixel.swap(0, 2);
        let alpha = pixel[3] as f32 / 255.0;
        for (channel, background) in pixel.iter_mut().zip(background) {
            *channel = (*channel as f32 * alpha + background * (1.0 - alpha)).round() as u8;
        }
        pixel[3] = 255;
    }
    let buffer = image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels)
        .context("the diagram's pixel buffer has the wrong size")?;
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)
            .with_context(|| format!("creating {}", directory.display()))?;
    }
    buffer
        .save_with_format(path, image::ImageFormat::Png)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// The theme the vendor renderer draws inline diagrams with, so the tab
/// matches the note. A copy of `markdown::mermaid::build_mermaid_theme`, which
/// is private; a field upstream adds to `MermaidTheme` fails to compile here.
pub(crate) fn mermaid_theme(cx: &App) -> mermaid_render::MermaidTheme {
    let colors = cx.theme().colors();
    let theme_settings = ThemeSettings::get_global(cx);
    let is_dark = !cx.theme().appearance.is_light();

    let players = cx.theme().players();
    let git_branch_colors = std::array::from_fn(|i| players.0[i % players.0.len()].cursor);
    let git_branch_label_colors = git_branch_colors.map(mermaid_render::text_color_for_background);

    mermaid_render::MermaidTheme {
        dark_mode: is_dark,
        font_family: gpui::font_name_with_fallbacks(
            theme_settings.mermaid_font_family().as_ref(),
            "system-ui",
        )
        .to_string(),
        background: colors.editor_background,
        primary_color: colors.surface_background,
        primary_text_color: colors.text,
        primary_border_color: colors.border,
        secondary_color: colors.element_background,
        tertiary_color: colors.ghost_element_hover,
        line_color: colors.border,
        text_color: colors.text,
        edge_label_background: colors.editor_background,
        cluster_background: colors.panel_background,
        cluster_border: colors.border_variant,
        note_background: colors.surface_background,
        note_border: colors.border_variant,
        actor_background: colors.element_background,
        actor_border: colors.border,
        activation_background: colors.ghost_element_hover,
        activation_border: colors.border,
        git_branch_colors,
        git_branch_label_colors,
        er_attr_bg_odd: colors.surface_background,
        er_attr_bg_even: colors.element_background,
        error_color: cx.theme().status().error,
        warning_color: cx.theme().status().warning,
        accent_colors: players
            .0
            .iter()
            .map(|player| mermaid_render::AccentColor {
                foreground: player.cursor,
                background: player.background,
            })
            .collect(),
    }
}
