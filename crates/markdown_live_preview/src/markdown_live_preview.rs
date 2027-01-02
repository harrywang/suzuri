//! Obsidian-style live preview for markdown buffers.
//!
//! When enabled, markdown syntax markers (`**`, `*`, `~~`, backticks, link
//! targets, list bullets) are hidden and rendered inline, and block elements
//! (headings, tables, images, mermaid diagrams, horizontal rules) are replaced
//! with rendered widgets. Raw markdown is revealed for editing per token: an
//! inline construct reveals when the selection touches it, and a block
//! reveals when the selection reaches its lines, mirroring Obsidian's Live
//! Preview mode. Tables, images, and frontmatter are the exception: they are
//! edited through their widgets and only reveal source via their `</>` button.

use std::{
    any::TypeId,
    borrow::Cow,
    cell::RefCell,
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};

use collections::{HashMap, HashSet};
use editor::{
    Addon, Editor, EditorEvent, FoldPlaceholder, HighlightKey, RowHighlightOptions, RowMotion,
    display_map::{
        BlockId, BlockPlacement, BlockProperties, BlockStyle, Concealment, CustomBlockId,
        RenderBlock, ToDisplayPoint as _,
    },
};
use gpui::{
    App, AppContext as _, ClipboardItem, Context, ElementId, Empty, Entity, Focusable as _, Font,
    FontWeight, HighlightStyle, Hsla, ImageSource, IntoElement, MouseButton, MouseDownEvent,
    Resource, RetainAllImageCache, SharedString, SharedUri, StrikethroughStyle, StyledText,
    Subscription, TextAlign, TextStyleRefinement, UnderlineStyle, WeakEntity, Window, actions,
    rems, svg,
};
use language::LanguageName;
use markdown::{HeadingLevelStyles, Markdown, MarkdownElement, MarkdownFont, MarkdownStyle};
use math_render::{MathStyle, MathTheme};
use multi_buffer::{
    Anchor, MultiBufferOffset, MultiBufferRow, MultiBufferSnapshot, ToOffset as _, ToPoint as _,
};
use project::{PathChange, Project, ProjectPath};
use settings::{IntoGpui as _, RegisterSetting, Settings, SettingsStore};
use text::Point;
use ui::{Checkbox, ContextMenu, ContextMenuEntry, ToggleState, prelude::*};
use util::ResultExt as _;

actions!(
    markdown,
    [
        /// Toggles Obsidian-style live preview rendering in the current markdown buffer.
        ToggleLivePreview
    ]
);

/// Type tag used to scope this crate's folds so they can be added and removed
/// without disturbing user folds or other fold consumers.
struct LivePreviewFoldTag;

const MARKDOWN: &str = "Markdown";
const MARKDOWN_INLINE: &str = "Markdown-Inline";

pub use citations::{Bibliography, CitationCompletionProvider, CitationSemanticsProvider};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkdownHeadingStyle {
    pub font_size: f32,
    pub font_weight: FontWeight,
}

impl MarkdownHeadingStyle {
    fn with_content(self, content: Option<settings::MarkdownHeadingStyleSettingsContent>) -> Self {
        let Some(content) = content else {
            return self;
        };
        Self {
            font_size: content
                .font_size
                .filter(|size| size.is_finite() && *size > 0.0)
                .unwrap_or(self.font_size),
            font_weight: content
                .font_weight
                .map(|weight| weight.into_gpui())
                .unwrap_or(self.font_weight),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkdownHeadingStyles {
    pub h1: MarkdownHeadingStyle,
    pub h2: MarkdownHeadingStyle,
    pub h3: MarkdownHeadingStyle,
    pub h4: MarkdownHeadingStyle,
    pub h5: MarkdownHeadingStyle,
    pub h6: MarkdownHeadingStyle,
}

impl Default for MarkdownHeadingStyles {
    fn default() -> Self {
        Self {
            h1: MarkdownHeadingStyle {
                font_size: 1.75,
                font_weight: FontWeight::SEMIBOLD,
            },
            h2: MarkdownHeadingStyle {
                font_size: 1.4,
                font_weight: FontWeight::SEMIBOLD,
            },
            h3: MarkdownHeadingStyle {
                font_size: 1.2,
                font_weight: FontWeight::SEMIBOLD,
            },
            h4: MarkdownHeadingStyle {
                font_size: 1.0,
                font_weight: FontWeight::SEMIBOLD,
            },
            h5: MarkdownHeadingStyle {
                font_size: 0.875,
                font_weight: FontWeight::SEMIBOLD,
            },
            h6: MarkdownHeadingStyle {
                font_size: 0.85,
                font_weight: FontWeight::SEMIBOLD,
            },
        }
    }
}

impl MarkdownHeadingStyles {
    fn for_level(self, level: u8) -> MarkdownHeadingStyle {
        match level {
            1 => self.h1,
            2 => self.h2,
            3 => self.h3,
            4 => self.h4,
            5 => self.h5,
            _ => self.h6,
        }
    }
}
const HEADING_LINE_HEIGHT_MULTIPLIER: f32 = 1.25;

#[derive(Clone, Copy, Debug, PartialEq)]
struct HeadingMetrics {
    text: MarkdownHeadingStyle,
    font_size: gpui::Pixels,
    content_line_height: gpui::Pixels,
}

fn heading_metrics(level: Option<u8>, cx: &App) -> HeadingMetrics {
    let theme = theme_settings::ThemeSettings::get_global(cx);
    let text = level.map_or(
        MarkdownHeadingStyle {
            font_size: 1.0,
            font_weight: theme.buffer_font.weight,
        },
        |level| {
            MarkdownLivePreviewSettings::get_global(cx)
                .heading_styles
                .for_level(level)
        },
    );
    let base_font_size = theme.buffer_font_size(cx);
    let font_size = base_font_size * text.font_size;
    let content_line_height = level.map_or_else(
        || (base_font_size * theme.line_height()).round(),
        |_| {
            let text_system = cx.text_system();
            let mut font = note_font(cx);
            font.weight = text.font_weight;
            let font_id = text_system.resolve_font(&font);
            let glyph_height = text_system.ascent(font_id, font_size)
                + text_system.descent(font_id, font_size).abs();
            glyph_height * HEADING_LINE_HEIGHT_MULTIPLIER
        },
    );
    HeadingMetrics {
        text,
        font_size,
        content_line_height,
    }
}

fn heading_visual_rows(level: Option<u8>, cx: &App) -> f32 {
    let base = heading_metrics(None, cx).content_line_height;
    let heading = heading_metrics(level, cx).content_line_height;
    (heading / base).max(1.0)
}
#[derive(Clone, Debug, Default, PartialEq, RegisterSetting)]

pub struct MarkdownLivePreviewSettings {
    pub enabled: bool,
    pub font_family: Option<SharedString>,
    pub heading_styles: MarkdownHeadingStyles,
    pub block_quote_border_color: settings::MarkdownQuoteBorderColor,
    pub block_quote_border_width: Option<f32>,
    pub block_quote_gap: Option<f32>,
    pub block_quote_paragraph_spacing: Option<f32>,
}

impl Settings for MarkdownLivePreviewSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        // Notes share Zed's markdown preview font. Unlike the preview pane,
        // an unset font keeps the buffer font rather than the UI font, so a
        // note looks like the rest of the editor unless a font is chosen.
        let font_family = content
            .markdown_preview
            .as_ref()
            .and_then(|preview| preview.font_family.as_ref())
            .map(|family| SharedString::from(family.0.to_string()));
        let content = content.markdown_live_preview.clone().unwrap_or_default();
        let heading_content = content.heading_styles.unwrap_or_default();
        let defaults = MarkdownHeadingStyles::default();
        Self {
            enabled: content.enabled.unwrap_or(true),
            font_family,
            block_quote_border_color: content.block_quote_border_color.unwrap_or_default(),
            block_quote_border_width: content
                .block_quote_border_width
                .filter(|value| value.is_finite() && *value >= 0.0),
            block_quote_gap: content
                .block_quote_gap
                .filter(|value| value.is_finite() && *value >= 0.0),
            block_quote_paragraph_spacing: content
                .block_quote_paragraph_spacing
                .filter(|value| value.is_finite() && *value >= 0.0),
            heading_styles: MarkdownHeadingStyles {
                h1: defaults.h1.with_content(heading_content.h1),
                h2: defaults.h2.with_content(heading_content.h2),
                h3: defaults.h3.with_content(heading_content.h3),
                h4: defaults.h4.with_content(heading_content.h4),
                h5: defaults.h5.with_content(heading_content.h5),
                h6: defaults.h6.with_content(heading_content.h6),
            },
        }
    }
}

pub fn init(cx: &mut App) {
    cx.observe_new(register_editor).detach();
}

/// The font a rendered note is drawn in: the buffer font, with its family
/// replaced when `markdown_preview.font_family` names one.
fn note_font(cx: &App) -> Font {
    let mut font = theme_settings::ThemeSettings::get_global(cx)
        .buffer_font
        .clone();
    if let Some(family) = &MarkdownLivePreviewSettings::get_global(cx).font_family {
        font.family = family.clone();
    }
    font
}

/// The family inline code is drawn in, when it differs from the note's own:
/// `markdown_preview.code_font_family`, or the buffer font when that is unset.
fn inline_code_font_family(cx: &App) -> Option<&'static str> {
    // A highlight key is `Copy`, so it names its font with a static string.
    // Only the families someone picks in settings are ever kept.
    static FAMILIES: LazyLock<parking_lot::Mutex<HashSet<&'static str>>> =
        LazyLock::new(Default::default);

    let family = theme_settings::ThemeSettings::get_global(cx).markdown_preview_code_font_family();
    if *family == note_font(cx).family {
        return None;
    }
    let mut families = FAMILIES.lock();
    if let Some(family) = families.get(family.as_ref()) {
        return Some(*family);
    }
    let family: &'static str = Box::leak(family.to_string().into_boxed_str());
    families.insert(family);
    Some(family)
}

/// Puts the editor in the note font while live preview renders it, and back
/// in the buffer font when it shows source (preview off, a non-markdown
/// buffer, an expanded diff).
fn apply_note_font(editor: &mut Editor, rendering: bool, cx: &mut Context<Editor>) {
    let family = if rendering {
        MarkdownLivePreviewSettings::get_global(cx)
            .font_family
            .clone()
    } else {
        None
    };
    let Some(addon) = editor.addon_mut::<LivePreviewAddon>() else {
        return;
    };
    // Every full editor gets this addon, so leave alone the refinement of
    // one this font never touched.
    if addon.note_font_family == family {
        return;
    }
    addon.note_font_family = family.clone();
    editor.set_text_style_refinement(TextStyleRefinement {
        font_family: family,
        ..Default::default()
    });
    cx.notify();
}

fn register_editor(editor: &mut Editor, window: Option<&mut Window>, cx: &mut Context<Editor>) {
    let Some(window) = window else {
        return;
    };
    if !editor.mode().is_full() {
        return;
    }

    // A file blamed for the previous launch's panic opens with live preview
    // off, since this crate's rendering is the likeliest home of a
    // file-specific panic; `ToggleLivePreview` turns it back on for a retry.
    let quarantined = editor
        .buffer()
        .read(cx)
        .as_singleton()
        .and_then(|buffer| {
            let file = buffer.read(cx).file()?;
            Some(language::LocalFile::abs_path(file.as_local()?, cx))
        })
        .is_some_and(|path| suzuri_recovery::should_disable_live_preview(&path, cx));

    let mut subscriptions = Vec::new();
    subscriptions.push(
        cx.subscribe_self(|editor, event: &EditorEvent, cx| match event {
            EditorEvent::Reparsed(_) => recompute(editor, cx),
            EditorEvent::SelectionsChanged { .. } => {
                if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                    let resizing = addon
                        .last_resize_at
                        .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500));
                    if !resizing {
                        addon.selected_image = None;
                    }
                    addon.selected_cells = None;
                }
                let mouse_released = editor.selections.pending_anchor().is_none();
                if let Some(addon) = editor.addon_mut::<LivePreviewAddon>()
                    && addon.focus_awaits_mouse_up
                    && mouse_released
                {
                    addon.focus_awaits_mouse_up = false;
                    addon.focused = true;
                }
                if selection_changes_decorations(editor, cx) {
                    apply_decorations(editor, cx);
                }
            }
            EditorEvent::Focused | EditorEvent::Blurred => {
                let focused = matches!(event, EditorEvent::Focused);
                // A click focuses the editor with the button still down.
                // Revealing then would move the text out from under the
                // pointer, and the slightest drag would select up to wherever
                // it had moved, so the reveal waits for the button's release.
                let mouse_down = editor.selections.pending_anchor().is_some();
                if let Some(addon) = editor.addon_mut::<LivePreviewAddon>()
                    && addon.reveal_requires_focus
                {
                    if focused && mouse_down {
                        addon.focus_awaits_mouse_up = true;
                    } else {
                        addon.focus_awaits_mouse_up = false;
                        if addon.focused != focused {
                            addon.focused = focused;
                            apply_decorations(editor, cx);
                        }
                    }
                }
            }
            _ => {}
        }),
    );

    // Closing the search bar clears the matches but leaves the selection where
    // it was, so no selection change hides the source the search revealed.
    subscriptions.push(
        cx.subscribe_self(|editor, _: &workspace::searchable::SearchEvent, cx| {
            if editor.selection_is_from_search()
                && !has_search_matches(editor)
                && editor
                    .addon_mut::<LivePreviewAddon>()
                    .is_some_and(|addon| addon.source_revealed.take().is_some())
            {
                apply_decorations(editor, cx);
            }
        }),
    );

    // The editor does not re-emit hunk expansion as an `EditorEvent`, so the
    // recompute that hides the preview while a diff is expanded (see
    // `extract_markers`) needs the multibuffer's own event.
    let multibuffer = editor.buffer().clone();
    subscriptions.push(cx.subscribe(
        &multibuffer,
        |editor, _, event: &multi_buffer::Event, cx| {
            if matches!(event, multi_buffer::Event::DiffHunksToggled) {
                recompute(editor, cx);
            }
        },
    ));

    subscriptions.push(cx.observe_global::<theme::GlobalTheme>(|editor, cx| {
        let markers = editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.markers.clone());
        apply_emphasis_highlights(editor, markers.as_deref(), cx);
        apply_heading_line_styles(editor, markers.as_deref(), cx);
    }));

    subscriptions.push(cx.observe_global::<SettingsStore>(|editor, cx| {
        recompute(editor, cx);
    }));

    // A formula's height is known only once its render finishes, after the
    // decorations pass that concealed it.
    subscriptions.push(cx.observe_global::<MathCache>(apply_math_line_styles));

    let weak_editor = cx.weak_entity();
    subscriptions.push(
        editor.register_action::<ToggleLivePreview>(move |_, _window, cx| {
            weak_editor
                .update(cx, |editor, cx| {
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        let enabled = addon
                            .enabled_override
                            .unwrap_or_else(|| MarkdownLivePreviewSettings::get_global(cx).enabled);
                        addon.enabled_override = Some(!enabled);
                    }
                    recompute(editor, cx);
                })
                .log_err();
        }),
    );

    // Pasting an image saves it into the attachments folder and inserts an
    // embed link (Obsidian-style); text pastes pass through untouched.
    let weak_editor = cx.weak_entity();
    subscriptions.push(
        editor.register_action::<editor::actions::Paste>(move |_, _window, cx| {
            let handled = weak_editor
                .update(cx, |editor, cx| {
                    editor::items::paste_clipboard_image(editor, cx)
                })
                .unwrap_or(false);
            if !handled {
                prepare_edit(&weak_editor, cx);
                cx.propagate();
            }
        }),
    );

    // Copy/Cut take a selected table row/column as text; cell editing and
    // source selection can't span cells, so this is the only way to copy one.
    let weak_editor = cx.weak_entity();
    subscriptions.push(
        editor.register_action::<editor::actions::Copy>(move |_, _window, cx| {
            if !copy_selected_table_cells(&weak_editor, cx)
                && !copy_selected_table_unit(&weak_editor, cx)
            {
                cx.propagate();
            }
        }),
    );
    let weak_editor = cx.weak_entity();
    subscriptions.push(
        editor.register_action::<editor::actions::Cut>(move |_, _window, cx| {
            let cut_cells = copy_selected_table_cells(&weak_editor, cx)
                && clear_selected_table_cells(&weak_editor, cx);
            if !cut_cells
                && !(copy_selected_table_unit(&weak_editor, cx)
                    && delete_selected_table_unit(&weak_editor, cx))
            {
                // With nothing selected, Cut takes the line, and a widget is one.
                let has_selected_text = weak_editor
                    .read_with(cx, |editor, cx| {
                        let snapshot = editor.buffer().read(cx).snapshot(cx);
                        selection_offset_ranges(editor, &snapshot)
                            .iter()
                            .any(|range| !range.is_empty())
                    })
                    .unwrap_or(false);
                if has_selected_text {
                    prepare_edit(&weak_editor, cx);
                }
                cx.propagate();
            }
        }),
    );

    let weak_editor = cx.weak_entity();
    subscriptions.push(
        editor.register_action::<editor::actions::Cancel>(move |_, _window, cx| {
            let cleared = weak_editor
                .update(cx, |editor, cx| {
                    let addon = editor.addon_mut::<LivePreviewAddon>()?;
                    let had_selection = addon.selected_cells.take().is_some()
                        | addon.selected_table_unit.take().is_some();
                    cx.notify();
                    had_selection.then_some(())
                })
                .ok()
                .flatten()
                .is_some();
            if !cleared {
                cx.propagate();
            }
        }),
    );

    // Backspace/Delete removes a selected table row/column (Obsidian-style)
    // instead of editing text; without a selection they pass through.
    let weak_editor = cx.weak_entity();
    subscriptions.push(editor.register_action::<editor::actions::Backspace>(
        move |_, _window, cx| {
            if !clear_selected_table_cells(&weak_editor, cx)
                && !delete_selected_table_unit(&weak_editor, cx)
            {
                prepare_edit(&weak_editor, cx);
                if !delete_adjacent_citation(&weak_editor, false, cx)
                    && !delete_adjacent_to_block(&weak_editor, false, cx)
                {
                    cx.propagate();
                }
            }
        },
    ));
    let weak_editor = cx.weak_entity();
    subscriptions.push(
        editor.register_action::<editor::actions::Delete>(move |_, _window, cx| {
            if !clear_selected_table_cells(&weak_editor, cx)
                && !delete_selected_table_unit(&weak_editor, cx)
            {
                prepare_edit(&weak_editor, cx);
                if !delete_adjacent_citation(&weak_editor, true, cx)
                    && !delete_adjacent_to_block(&weak_editor, true, cx)
                {
                    cx.propagate();
                }
            }
        }),
    );

    subscriptions.extend([
        prepare_edit_before::<editor::actions::Newline>(editor, cx),
        prepare_edit_before::<editor::actions::Tab>(editor, cx),
        prepare_edit_before::<editor::actions::DeleteToPreviousWordStart>(editor, cx),
        prepare_edit_before::<editor::actions::DeleteToPreviousSubwordStart>(editor, cx),
        prepare_edit_before::<editor::actions::DeleteToNextWordEnd>(editor, cx),
        prepare_edit_before::<editor::actions::DeleteToNextSubwordEnd>(editor, cx),
        prepare_edit_before::<editor::actions::DeleteToBeginningOfLine>(editor, cx),
        prepare_edit_before::<editor::actions::DeleteToEndOfLine>(editor, cx),
        prepare_edit_before::<editor::actions::KillRingCut>(editor, cx),
    ]);

    // A vertical motion into a rendered quote must resolve against its source
    // rows, so the quote is revealed before the editor's own handler runs. These
    // listeners run ahead of the built-in ones and always pass the action on.
    // Intercepting here rather than inside `Editor::move_up` and friends keeps
    // `navigation.rs` identical to upstream.
    use editor::actions::{
        MoveDownByLines, MoveUpByLines, SelectDown, SelectDownByLines, SelectUp, SelectUpByLines,
    };
    use zed_actions::editor::{MoveDown, MoveUp};
    for row_delta in [-1, 1] {
        let weak_editor = cx.weak_entity();
        let reveal = move |cx: &mut App| {
            weak_editor
                .update(cx, |editor, cx| {
                    editor.prepare_vertical_navigation(row_delta, true, false, cx);
                })
                .log_err();
            cx.propagate();
        };
        if row_delta < 0 {
            let on_move = reveal.clone();
            subscriptions.push(editor.register_action::<MoveUp>(move |_, _, cx| on_move(cx)));
            subscriptions.push(editor.register_action::<SelectUp>(move |_, _, cx| reveal(cx)));
        } else {
            let on_move = reveal.clone();
            subscriptions.push(editor.register_action::<MoveDown>(move |_, _, cx| on_move(cx)));
            subscriptions.push(editor.register_action::<SelectDown>(move |_, _, cx| reveal(cx)));
        }
    }
    // The by-lines motions keep their line count private to the editor crate, so
    // the distance is unknown here: reveal every editable quote in the direction
    // of travel. They are bound in no default keymap, and the blocks a motion
    // does not land in are restored by the recompute its selection change triggers.
    for upward in [true, false] {
        let weak_editor = cx.weak_entity();
        let reveal = move |cx: &mut App| {
            weak_editor
                .update(cx, |editor, cx| {
                    reveal_editable_blocks_toward(editor, upward, cx);
                })
                .log_err();
            cx.propagate();
        };
        if upward {
            let on_move = reveal.clone();
            subscriptions
                .push(editor.register_action::<MoveUpByLines>(move |_, _, cx| on_move(cx)));
            subscriptions
                .push(editor.register_action::<SelectUpByLines>(move |_, _, cx| reveal(cx)));
        } else {
            let on_move = reveal.clone();
            subscriptions
                .push(editor.register_action::<MoveDownByLines>(move |_, _, cx| on_move(cx)));
            subscriptions
                .push(editor.register_action::<SelectDownByLines>(move |_, _, cx| reveal(cx)));
        }
    }

    // Local images are cached by path, so overwriting a file in place (say,
    // re-cropping a screenshot) would otherwise keep serving the bitmap
    // decoded on first render for the life of the process: gpui's app-level
    // asset cache is never evicted, and outlives the document. Owning the
    // cache lets a change on disk drop just that entry, and lets closing the
    // editor release every image it decoded.
    let image_cache = RetainAllImageCache::new(cx);
    if let Some(project) = editor.project().cloned() {
        let bibliography = Bibliography::global(cx);
        Bibliography::ensure_project(&bibliography, &project, cx);
        // Recompute when a `.bib` finishes parsing, so keys resolve (or stop
        // resolving) and the reference list re-renders without waiting for
        // the next edit.
        subscriptions.push(cx.observe(&bibliography, |editor, _, cx| {
            recompute(editor, cx);
        }));
        // A `.csl` file a note points at loads asynchronously; rendering
        // switches from APA to it the moment it arrives.
        let style_files = citations::StyleFiles::global(cx);
        subscriptions.push(cx.observe(&style_files, |editor, _, cx| {
            recompute(editor, cx);
        }));
        editor.set_completion_provider(Some(Rc::new(CitationCompletionProvider::new(
            project.clone(),
            cx,
        ))));
        // Hovering a resolved cite key shows the reference card; wrapping
        // (rather than replacing) keeps LSP hovers and the rest of the
        // semantics surface working.
        if let Some(semantics) = editor.semantics_provider() {
            editor.set_semantics_provider(Some(Rc::new(CitationSemanticsProvider::new(
                semantics, cx,
            ))));
        }
        subscriptions.push(cx.subscribe_in(&project, window, {
            let image_cache = image_cache.clone();
            let bibliography = bibliography.clone();
            move |editor, project, event, window, cx| {
                let project::Event::WorktreeUpdatedEntries(worktree_id, changes) = event else {
                    return;
                };
                let Some(worktree) = project.read(cx).worktree_for_id(*worktree_id, cx) else {
                    return;
                };
                let (
                    changed_images,
                    changed_notes,
                    note_created,
                    changed_bibs,
                    removed_bibs,
                    changed_styles,
                ) = {
                    let worktree = worktree.read(cx);
                    let mut images = Vec::new();
                    let mut notes = Vec::new();
                    let mut created = false;
                    let mut bibs = Vec::new();
                    let mut removed_bibs = Vec::new();
                    let mut styles = Vec::new();
                    for (path, _, change) in changes.iter() {
                        // A style file edited or dropped in is read again
                        // on the next render.
                        if path.extension().is_some_and(|extension| extension == "csl")
                            && *change != PathChange::Loaded
                        {
                            styles.push(worktree.absolutize(path));
                            continue;
                        }
                        // Unlike images and notes below, `.bib` files do want
                        // the initial scan's `Loaded`: a worktree that
                        // finishes scanning after the editor opened is how its
                        // bibliography gets discovered at all, and reparsing
                        // one already indexed is idempotent.
                        if path.extension().is_some_and(|extension| extension == "bib") {
                            let absolute = worktree.absolutize(path);
                            if *change == PathChange::Removed {
                                removed_bibs.push(absolute);
                            } else {
                                bibs.push(absolute);
                            }
                            continue;
                        }
                        // `Loaded` is the initial scan reporting what was
                        // already there, not a change; acting on it would
                        // re-decode every image in the project on open.
                        if *change == PathChange::Loaded {
                            continue;
                        }
                        let Some(extension) = path.extension() else {
                            continue;
                        };
                        let absolute = worktree.absolutize(path);
                        if is_image_extension(extension) {
                            // Matches how `resolve_image_source` keys the
                            // cache. A just-deleted file cannot be
                            // canonicalized; fall back to the literal path so
                            // an exactly-spelled reference still evicts.
                            images.push(std::fs::canonicalize(&absolute).unwrap_or(absolute));
                        } else if is_note_extension(extension) {
                            created |=
                                matches!(change, PathChange::Added | PathChange::AddedOrUpdated);
                            notes.push(absolute);
                        }
                    }
                    (images, notes, created, bibs, removed_bibs, styles)
                };

                if !changed_bibs.is_empty() {
                    Bibliography::reload_paths(&bibliography, project, changed_bibs, cx);
                }
                if !changed_styles.is_empty() {
                    let style_files = citations::StyleFiles::global(cx);
                    for path in changed_styles {
                        citations::StyleFiles::forget(&style_files, &path, cx);
                    }
                }
                for path in removed_bibs {
                    Bibliography::remove_path(&bibliography, &path, cx);
                }

                if !changed_images.is_empty() {
                    image_cache.update(cx, |image_cache, cx| {
                        for path in changed_images {
                            image_cache.remove(
                                &Resource::Path(Arc::from(path.as_path())),
                                window,
                                cx,
                            );
                        }
                    });
                    // The widgets keep their blocks; they just need to redraw
                    // so the evicted images are fetched again.
                    cx.notify();
                }

                // A transclusion's content is baked into its block when the
                // block is inserted, so unlike an image it needs a recompute
                // rather than a repaint to pick a changed note up.
                if !changed_notes.is_empty() && evict_embeds(&changed_notes, note_created, cx) {
                    recompute(editor, cx);
                }
            }
        }));
    }

    editor.register_addon(LivePreviewAddon {
        enabled_override: quarantined.then_some(false),
        note_font_family: None,
        code_font_family: None,
        image_cache,
        markers: None,
        applied_blocks: Vec::new(),
        applied_reveal: None,
        #[cfg(test)]
        decoration_passes: 0,
        markdown_blocks: HashMap::default(),
        selected_image: None,
        active_cell: None,
        active_property: None,
        selected_table_unit: None,
        selected_cells: None,
        cell_press: None,
        drag_source: None,
        drop_boundary: None,
        handle_press: None,
        source_revealed: None,
        revealed_for_edit: RefCell::new(None),
        last_resize_at: None,
        image_move: None,
        callout_collapse: Vec::new(),
        concealed_math: Vec::new(),
        math_line_styles: BTreeMap::new(),
        reveal_requires_focus: false,
        focused: false,
        focus_awaits_mouse_up: false,
        _subscriptions: subscriptions,
    });

    // The buffer may already be parsed by the time this editor is created, in
    // which case no `Reparsed` event will arrive; compute an initial pass.
    let weak_editor = cx.weak_entity();
    window.defer(cx, move |_window, cx| {
        weak_editor
            .update(cx, |editor, cx| recompute(editor, cx))
            .ok();
    });
}

struct LivePreviewAddon {
    /// Per-editor override set by the toggle action; falls back to the setting.
    enabled_override: Option<bool>,
    /// Cache backing every local image this editor renders, so a file changed
    /// on disk can be evicted from it. See `register_editor`.
    image_cache: Entity<RetainAllImageCache>,
    markers: Option<Arc<MarkerSet>>,
    applied_blocks: Vec<AppliedBlock>,
    /// What the selection revealed when `apply_decorations` last ran, so that
    /// a selection change that reveals nothing else can skip it.
    applied_reveal: Option<AppliedReveal>,
    #[cfg(test)]
    decoration_passes: usize,
    markdown_blocks: HashMap<(usize, usize), (String, Entity<Markdown>, Subscription)>,
    /// The image widget currently selected (Obsidian-style click state),
    /// identified by its marker range.
    selected_image: Option<Range<Anchor>>,
    /// The table cell currently being edited in place.
    active_cell: Option<ActiveTableCell>,
    /// The frontmatter property currently being edited in place through the
    /// Properties card.
    active_property: Option<ActivePropertyEdit>,
    selected_table_unit: Option<TableUnitSelection>,
    selected_cells: Option<TableCellSelection>,
    /// The table cell the left button went down on, so dragging out of it
    /// into another cell starts a cell selection. Cleared on mouse up.
    cell_press: Option<(Range<Anchor>, TableCellPosition)>,
    /// Unit being dragged (outlined in place, Obsidian-style) and the unit
    /// the pointer is currently over (gets the insertion line). Rendered
    /// only while a drag is active.
    drag_source: Option<TableUnitSelection>,
    /// Insertion point the pointer currently indicates, with half-cell
    /// precision: hovering the near half of a unit targets the boundary
    /// before it, the far half the boundary after it.
    drop_boundary: Option<(Range<Anchor>, TableBoundary)>,
    /// Position of the last mouse-down on a table handle. Selection commits
    /// on mouse-up only if the pointer barely moved; recording this must NOT
    /// notify — a re-render between press and move would drop gpui's
    /// per-frame drag-arming listeners and kill the drag gesture.
    handle_press: Option<gpui::Point<gpui::Pixels>>,
    /// Block explicitly revealed via its `</>` button. Tables and images
    /// only show source through this, never from cursor overlap alone.
    source_revealed: Option<Range<Anchor>>,
    /// The block an edit is about to change, for the next `apply_decorations`
    /// to move into `source_revealed`. The editor asks which blocks to reveal
    /// through a shared reference, hence the cell.
    revealed_for_edit: RefCell<Option<Range<Anchor>>>,
    /// When a resize drag last wrote a width, so selection isn't cleared by
    /// the selection refresh that buffer edits trigger mid-drag.
    last_resize_at: Option<std::time::Instant>,
    /// The image widget currently being dragged to a new position, with the
    /// row its line will land above (`None` while the pointer is outside the
    /// text area). Set from `on_drag_move`, consumed on mouse up.
    image_move: Option<(Range<Anchor>, Option<u32>)>,
    /// Callouts the reader has expanded or collapsed by clicking their title,
    /// overriding the `+`/`-` their syntax asks for. Anchored, so the state
    /// follows the callout as text above it changes.
    callout_collapse: Vec<(Range<Anchor>, bool)>,
    /// Inline formulas concealed behind their rendered image this pass,
    /// whose rows `apply_math_line_styles` grows to fit.
    concealed_math: Vec<(Range<Anchor>, MathKey)>,
    /// Line styles `apply_math_line_styles` last applied, by key.
    math_line_styles: BTreeMap<usize, Vec<Range<Anchor>>>,
    /// Set by [`reveal_source_only_while_focused`]: the selection reveals
    /// source only while `focused`, so the editor reads as a rendered
    /// document until it is clicked into.
    reveal_requires_focus: bool,
    /// Tracked from the editor's focus events, and only while
    /// `reveal_requires_focus` is set.
    focused: bool,
    /// The editor took focus from a mouse press that has not been released,
    /// so `focused` is still to be set.
    focus_awaits_mouse_up: bool,
    /// The family `apply_note_font` last put on the editor, if any.
    note_font_family: Option<SharedString>,
    /// The family inline code is highlighted in, to clear when it changes.
    code_font_family: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl LivePreviewAddon {
    /// Rendered prose blocks whose source can be edited in place: a motion that
    /// lands inside one must see its source rows, not the widget's.
    fn editable_replacement_blocks(&self) -> Vec<(Range<Anchor>, CustomBlockId)> {
        self.applied_blocks
            .iter()
            .filter(|block| matches!(block.kind, BlockRenderKind::Markdown) && !block.below)
            .map(|block| (block.range.clone(), block.block_id))
            .collect()
    }

    /// The editor resolves a selection inside a widget to the widget's whole
    /// source, so an edit there would replace an entire table or image.
    fn blocks_to_reveal_before_edit(&self, editor: &Editor, cx: &App) -> Vec<CustomBlockId> {
        if self.applied_blocks.is_empty() || editor.read_only(cx) {
            return Vec::new();
        }
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let selections = selection_offset_ranges(editor, &snapshot);
        let mut reveal = Vec::new();
        for block in self.applied_blocks.iter().filter(|block| !block.below) {
            let start = block.range.start.to_offset(&snapshot).0;
            let end = block.range.end.to_offset(&snapshot).0;
            if selections
                .iter()
                .any(|selection| start <= selection.start && selection.end <= end)
            {
                self.revealed_for_edit.replace(Some(block.range.clone()));
                reveal.push(block.block_id);
            }
        }
        reveal
    }
}

fn prepare_edit_before<A: gpui::Action>(
    editor: &mut Editor,
    cx: &mut Context<Editor>,
) -> gpui::Subscription {
    let weak_editor = cx.weak_entity();
    editor.register_action::<A>(move |_, _, cx| {
        prepare_edit(&weak_editor, cx);
        cx.propagate();
    })
}

/// Shows the source of a rendered block the selection is inside before an
/// action edits it. Typed text reaches the same code through the editor.
fn prepare_edit(weak_editor: &WeakEntity<Editor>, cx: &mut App) {
    weak_editor
        .update(cx, |editor, cx| editor.prepare_edit(cx))
        .log_err();
}

fn reveal_editable_blocks_toward(editor: &mut Editor, upward: bool, cx: &mut Context<Editor>) {
    let Some(addon) = editor.addon::<LivePreviewAddon>() else {
        return;
    };
    let candidates = addon.editable_replacement_blocks();
    if candidates.is_empty() {
        return;
    }
    let snapshot = editor.display_snapshot(cx);
    let head_rows = editor
        .selections
        .all::<Point>(&snapshot)
        .into_iter()
        .map(|selection| selection.head().row)
        .collect::<Vec<_>>();
    let reveal = candidates
        .into_iter()
        .filter_map(|(range, id)| {
            let start = range.start.to_point(&snapshot).row;
            let end = range.end.to_point(&snapshot).row;
            head_rows
                .iter()
                .any(|head| if upward { start <= *head } else { end >= *head })
                .then_some(id)
        })
        .collect::<HashSet<_>>();
    if !reveal.is_empty() {
        editor.remove_blocks(reveal, None, cx);
    }
}

impl Addon for LivePreviewAddon {
    fn blocks_to_reveal_before(
        &self,
        motion: &RowMotion,
        editor: &Editor,
        cx: &mut Context<Editor>,
    ) -> Vec<CustomBlockId> {
        let candidates = self.editable_replacement_blocks();
        if candidates.is_empty() && !matches!(motion, RowMotion::Edit) {
            return Vec::new();
        }
        let snapshot = editor.display_snapshot(cx);
        let selections = editor.selections.all::<Point>(&snapshot);
        match *motion {
            RowMotion::Edit => self.blocks_to_reveal_before_edit(editor, cx),
            RowMotion::Vertical {
                row_delta,
                display_lines,
                inclusive_selection,
            } => {
                if row_delta == 0 {
                    return Vec::new();
                }
                let fold_row = |point: Point, bias: text::Bias| {
                    snapshot
                        .fold_snapshot()
                        .to_fold_point(snapshot.inlay_snapshot().to_inlay_point(point), bias)
                        .row()
                };
                let targets = selections
                    .into_iter()
                    .map(|selection| {
                        let head = if inclusive_selection
                            && !selection.reversed
                            && !selection.is_empty()
                        {
                            editor::movement::left(
                                &snapshot,
                                selection.end.to_display_point(&snapshot),
                            )
                            .to_point(&snapshot)
                        } else {
                            selection.head()
                        };
                        let (row, max_row) = if display_lines {
                            (
                                snapshot
                                    .point_to_display_point(head, text::Bias::Left)
                                    .row()
                                    .0,
                                snapshot.max_point().row().0,
                            )
                        } else {
                            (
                                fold_row(head, text::Bias::Left),
                                snapshot.fold_snapshot().max_point().row(),
                            )
                        };
                        i64::from(row)
                            .saturating_add(row_delta)
                            .clamp(0, i64::from(max_row)) as u32
                    })
                    .collect::<Vec<_>>();
                candidates
                    .into_iter()
                    .filter_map(|(range, id)| {
                        let lands_inside = if display_lines {
                            let row = editor.row_for_block(id, cx)?;
                            let block = snapshot.block_for_id(BlockId::Custom(id))?;
                            let end = row.0.saturating_add(block.height());
                            targets
                                .iter()
                                .any(|target| *target >= row.0 && *target < end)
                        } else {
                            let start = fold_row(range.start.to_point(&snapshot), text::Bias::Left);
                            let end = fold_row(range.end.to_point(&snapshot), text::Bias::Right);
                            targets
                                .iter()
                                .any(|target| *target >= start && *target <= end)
                        };
                        lands_inside.then_some(id)
                    })
                    .collect()
            }
            RowMotion::Linewise { rows } => {
                let ranges = selections
                    .into_iter()
                    .map(|selection| {
                        let end_row = if !selection.is_empty() && selection.end.column == 0 {
                            selection.end.row.saturating_sub(1)
                        } else {
                            selection.end.row
                        };
                        selection.start.row..=end_row.saturating_add(rows)
                    })
                    .collect::<Vec<_>>();
                candidates
                    .into_iter()
                    .filter_map(|(range, id)| {
                        let start = range.start.to_point(&snapshot).row;
                        let end = range.end.to_point(&snapshot).row;
                        ranges
                            .iter()
                            .any(|range| start <= *range.end() && end >= *range.start())
                            .then_some(id)
                    })
                    .collect()
            }
        }
    }

    fn to_any(&self) -> &dyn std::any::Any {
        self
    }

    fn to_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

struct MarkerSet {
    inline: Vec<InlineMarker>,
    blocks: Vec<BlockMarker>,
    /// The heading block that names the reference list, when the note has
    /// one; `attach_references_block` turns it into the rendered list.
    references_heading: Option<Range<Anchor>>,
    /// Ranges that get an always-on strikethrough text decoration: themes
    /// color `~~struck~~` spans but do not apply the actual line-through, and
    /// with the delimiters hidden there would otherwise be no visual cue.
    strikethrough: Vec<Range<Anchor>>,
    /// Emphasis content, restyled preview-like (plain text color, true
    /// italic/bold) instead of source-mode syntax-highlight colors.
    italic: Vec<Range<Anchor>>,
    bold: Vec<Range<Anchor>>,
    false_emphasis: Vec<Range<Anchor>>,
    /// Link text, restyled to upright accent color so links read as
    /// clickable color while italics remain the only slanted text.
    link_text: Vec<Range<Anchor>>,
    /// All `[label]: url` reference definitions in the document, appended to
    /// each widget's mini-document so reference links and images resolve.
    definitions: String,
    /// Definition lines are muted: the preview hides them entirely, but
    /// invisible text is confusing in an editor, so they recede instead.
    definition_ranges: Vec<Range<Anchor>>,
    /// Ordered-list markers, restyled to the plain text color for
    /// consistency with bullet glyphs.
    ordered_markers: Vec<Range<Anchor>>,
    /// Pandoc-style citation keys (`@key` including the `@`), styled as
    /// reference chips once the surrounding brackets are concealed.
    citations: Vec<Range<Anchor>>,
    /// Whole bracketed citation groups (`[...]` inclusive). A citation is
    /// inserted as one token through completion, so backspacing at a group's
    /// end (or forward-deleting at its start) removes the whole group.
    citation_groups: Vec<Range<Anchor>>,
    /// Bare in-text citation keys (`@key` outside any brackets). Pandoc
    /// treats these as citations exactly like bracketed ones, and so does
    /// the styling: chip when the key resolves, red flag when it does not.
    /// The flagging only starts once the vault has a bibliography with
    /// entries, which is what keeps `@handles` in bib-less prose unflagged.
    bare_citations: Vec<Range<Anchor>>,
    /// Bodies of Obsidian `==highlight==` marks, painted with a highlighter
    /// background once the `==` delimiters are concealed.
    highlights: Vec<Range<Anchor>>,
    /// `==🔵highlight==` marks, by their color's index in `HIGHLIGHT_COLORS`.
    colored_highlights: [Vec<Range<Anchor>>; HIGHLIGHT_COLORS.len()],
    /// Obsidian tags (`#tag`, `#area/topic`), styled as chips. Unlike the
    /// other inline constructs a tag has no syntax to hide: the `#` is part
    /// of the tag's name, so it is styled in place rather than concealed.
    tags: Vec<Range<Anchor>>,
    /// Inline code content (between the backticks), styled like the
    /// preview's pill: plain text color on a faint background.
    code: Vec<Range<Anchor>>,
    /// Line breaks inside a paragraph that markdown reads as a space, each
    /// with the indentation that follows it. Joined for display only where
    /// the editor stands in for a rendered document; see
    /// [`reveal_source_only_while_focused`].
    soft_breaks: Vec<Range<Anchor>>,
}

#[derive(Clone)]
struct InlineMarker {
    range: Range<Anchor>,
    kind: InlineKind,
}

#[derive(Clone)]
enum InlineKind {
    /// Pure syntax to hide: emphasis delimiters, backticks, link brackets and
    /// destinations, etc. Reveals when the selection touches the enclosing
    /// construct (per-token reveal), not the whole line.
    Hide {
        /// The whole construct (e.g. `**bold**` including delimiters); the
        /// marker reveals when the selection touches this span.
        reveal_span: Range<Anchor>,
    },
    /// An unordered list marker, rendered as a bullet glyph.
    Bullet,
    /// A task list marker (`- [ ]` / `- [x]`), rendered as a clickable checkbox.
    Checkbox {
        checked: bool,
        /// The range of the `[ ]`/`[x]` marker itself, edited on toggle.
        marker_range: Range<Anchor>,
    },
    /// A footnote reference (`[^label]`), rendered as a raised chip carrying
    /// the label, the way a preview renders a superscript marker.
    Footnote { label: SharedString },
    /// A link rendered as its display text, opening its target on a plain
    /// click the way Obsidian's live preview does. The whole construct is
    /// concealed rather than just its syntax so the text can own the click;
    /// putting the cursor next to it hands back the raw markdown to edit.
    Link {
        destination: LinkDestination,
        label: SharedString,
    },
    /// A citation group (`[@key, p. 3; @other]` or a bare `@key`) rendered as
    /// the note's CSL style's in-text form, `(Vaswani et al., 2017, p. 3)` or
    /// `[1]`. The whole group is concealed; touching it hands back the
    /// source with its key chips.
    Citation { rendered: SharedString },
    /// A LaTeX formula (`$x$` or `$$x$$`), rendered as a typeset image.
    ///
    /// Rendering is asynchronous, so the placeholder reads whatever the shared
    /// [`MathCache`] holds for `source`; until that resolves it falls back to
    /// the LaTeX source, which is also what a formula that fails to parse keeps
    /// showing.
    Math {
        source: SharedString,
        style: MathStyle,
    },
}

/// Where a clickable link leads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum LinkDestination {
    /// What follows `[[` up to the alias pipe: a note name, with its
    /// `#heading` part if any, resolved against the whole project.
    Wikilink(SharedString),
    /// A markdown link's destination: a URL, or a path relative to the note.
    Markdown(SharedString),
}

struct BlockMarker {
    range: Range<Anchor>,
    height_estimate: u32,
    kind: BlockRenderKind,
    /// Leading-whitespace columns of the first line, so nested widgets (e.g.
    /// a code block inside a list item) keep their indentation.
    indent_columns: u32,
}

/// The warning under a References list, with a link to what fixes it.
#[derive(Clone, PartialEq)]
struct ReferencesNote {
    text: SharedString,
    link_label: SharedString,
    url: SharedString,
}

#[derive(Clone, PartialEq)]
enum BlockRenderKind {
    /// Rendered through `MarkdownElement`.
    Markdown,
    /// An ATX heading. It stays rendered when selected, showing its raw
    /// source inside the styled block so keyboard navigation does not collapse
    /// the heading back to an ordinary editor line.
    Heading { level: u8 },
    /// A horizontal rule, rendered as a plain divider: a lone `---` fed to
    /// the markdown parser would be misread as a frontmatter opener.
    Rule,
    /// YAML/TOML frontmatter, rendered as a compact properties card instead
    /// of the markdown crate's oversized metadata table.
    Frontmatter,
    /// A pipe table rendered as an editable grid: clicking a cell mounts a
    /// single-line editor over it, and structural buttons add rows/columns.
    Table(TableStructure),
    /// A standalone image, width-capped and honoring Obsidian's
    /// `![alt|640](path)` size syntax. When the destination is known the
    /// widget renders a bare image element (which the selection border hugs
    /// exactly); reference-style images fall back to the markdown renderer.
    Image {
        display_width: Option<f32>,
        destination: Option<String>,
        alt: String,
    },
    /// An Obsidian note transclusion (`![[Note]]`, `![[Note#Heading]]`),
    /// rendered as a card holding the target note's markdown. The body is
    /// loaded asynchronously and reaches the widget through [`EmbedCache`].
    Embed {
        target: String,
        section: Option<String>,
    },
    /// An Obsidian callout (`> [!note] Title`), rendered as a tinted card
    /// with its type's icon and color. `collapse` carries what the `+`/`-`
    /// suffix asked for: `None` when the callout is not collapsible at all.
    Callout {
        kind: CalloutKind,
        title: String,
        collapse: Option<bool>,
        syntax: CalloutSyntax,
    },
    /// A `References` (or `Bibliography`) heading, rendered together with the
    /// reference-list entries for every work the note cites, formatted in
    /// the note's CSL style. Each item is `(key, rendered text)`.
    References {
        items: Vec<(SharedString, SharedString)>,
        /// A line under the list, e.g. that the frontmatter names a style
        /// that is not bundled and APA is showing instead.
        note: Option<ReferencesNote>,
    },
    /// Display math (`$$...$$` alone on its lines), rendered as a centered
    /// typeset formula. Unlike other blocks, revealing its source does not
    /// remove the widget: the rendering stays below the source lines and
    /// live-updates while the formula is edited, following Obsidian.
    Math {
        /// The LaTeX between the delimiters.
        source: String,
    },
}

/// Obsidian's callout types, collapsed onto the handful of visual treatments
/// they actually have. Its full alias list maps many names onto one look —
/// `tip`, `hint`, and `important` are the same callout — so this models the
/// looks and resolves aliases into them.
///
/// An unrecognized type deliberately renders as `Note` rather than falling
/// back to a plain quote: a vault full of `[!recipe]` callouts should still
/// read as callouts.
/// How a callout is written, which decides how its body is cut out of its
/// source.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CalloutSyntax {
    /// Obsidian's `> [!type] Title` block quote.
    Quote,
    /// Quarto's fenced div, `::: {.callout-type}` … `:::`. Quarto takes the
    /// title from a leading heading in the body when no `title=` is given,
    /// and that heading then leaves the body.
    QuartoDiv { title_from_heading: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CalloutKind {
    Note,
    Abstract,
    Todo,
    Tip,
    Success,
    Question,
    Warning,
    Failure,
    Danger,
    Example,
    Quote,
}

impl CalloutKind {
    fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "abstract" | "summary" | "tldr" => Self::Abstract,
            "todo" => Self::Todo,
            "tip" | "hint" | "important" => Self::Tip,
            "success" | "check" | "done" => Self::Success,
            "question" | "help" | "faq" => Self::Question,
            "warning" | "caution" | "attention" => Self::Warning,
            "failure" | "fail" | "missing" | "bug" => Self::Failure,
            "danger" | "error" => Self::Danger,
            "example" => Self::Example,
            "quote" | "cite" => Self::Quote,
            _ => Self::Note,
        }
    }

    /// Quarto's five callout types. They share names with Obsidian's but
    /// not looks: Quarto draws `important` red, where Obsidian treats it as
    /// a tip, and `caution` orange like a warning.
    fn from_quarto_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "important" => Self::Danger,
            "caution" => Self::Warning,
            other => Self::from_name(other),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Note => IconName::Info,
            Self::Abstract => IconName::Notepad,
            Self::Todo => IconName::ListTodo,
            Self::Tip => IconName::Flame,
            Self::Success => IconName::Check,
            Self::Question => IconName::CircleHelp,
            Self::Warning => IconName::Warning,
            Self::Failure => IconName::XCircle,
            Self::Danger => IconName::BoltFilled,
            Self::Example => IconName::Book,
            Self::Quote => IconName::Quote,
        }
    }

    /// The callout's accent, taken from the theme's status palette so both
    /// Suzuri Light and Dark stay legible without pinning hex values.
    fn accent(self, cx: &App) -> Hsla {
        let status = cx.theme().status();
        match self {
            // Obsidian gives `example` a purple of its own, but the status
            // palette has no purple: `hint` is blue in Zed's base theme and
            // grey in Suzuri's, which would make this family collide with
            // `note` under one theme and with `quote` under the other. It
            // takes `info` and leans on its book icon to stay distinct.
            Self::Note | Self::Abstract | Self::Todo | Self::Example => status.info,
            Self::Tip | Self::Success => status.success,
            Self::Question | Self::Warning => status.warning,
            Self::Failure | Self::Danger => status.error,
            Self::Quote => cx.theme().colors().text_muted,
        }
    }

    /// What Obsidian titles an untitled callout: the type's own name.
    fn default_title(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Abstract => "Abstract",
            Self::Todo => "Todo",
            Self::Tip => "Tip",
            Self::Success => "Success",
            Self::Question => "Question",
            Self::Warning => "Warning",
            Self::Failure => "Failure",
            Self::Danger => "Danger",
            Self::Example => "Example",
            Self::Quote => "Quote",
        }
    }
}

#[derive(Clone, PartialEq)]
struct TableStructure {
    header: Vec<Range<Anchor>>,
    alignments: Vec<CellAlignment>,
    rows: Vec<Vec<Range<Anchor>>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CellAlignment {
    None,
    Left,
    Center,
    Right,
}

impl CellAlignment {
    fn text_align(self) -> TextAlign {
        match self {
            CellAlignment::None | CellAlignment::Left => TextAlign::Left,
            CellAlignment::Center => TextAlign::Center,
            CellAlignment::Right => TextAlign::Right,
        }
    }
}

impl TableStructure {
    /// All cell ranges in reading order, for Tab navigation.
    fn cells_in_order(&self) -> Vec<Range<Anchor>> {
        self.header
            .iter()
            .chain(self.rows.iter().flatten())
            .cloned()
            .collect()
    }
}

/// Payload for dragging a row handle to reorder rows within one table.
/// Table identity is an anchor resolved at drop time: the payload and the
/// drop target are captured on different frames, so raw offsets diverge as
/// soon as anything edits the buffer.
struct TableRowDrag {
    table_start: Anchor,
    row: usize,
}

/// Payload for dragging a column handle to reorder columns within one table.
struct TableColumnDrag {
    table_start: Anchor,
    column: usize,
}

/// An insertion point between rows or columns: `Row(i)`/`Column(i)` means
/// "insert before index i", with i == count meaning after the last.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TableBoundary {
    Row(usize),
    Column(usize),
}

/// A whole row or column selected via its hover handle, Obsidian-style.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TableUnit {
    /// Data row index (the header is not selectable).
    Row(usize),
    Column(usize),
}

struct TableUnitSelection {
    table_range: Range<Anchor>,
    unit: TableUnit,
}

/// A cell as (grid row, column), where grid row 0 is the header and grid row
/// `i + 1` is data row `i`.
type TableCellPosition = (usize, usize);

/// A rectangle of cells selected by dragging across them, Notion-style.
struct TableCellSelection {
    table_range: Range<Anchor>,
    anchor: TableCellPosition,
    head: TableCellPosition,
}

impl TableCellSelection {
    fn grid_rows(&self) -> std::ops::RangeInclusive<usize> {
        self.anchor.0.min(self.head.0)..=self.anchor.0.max(self.head.0)
    }

    fn columns(&self) -> std::ops::RangeInclusive<usize> {
        self.anchor.1.min(self.head.1)..=self.anchor.1.max(self.head.1)
    }
}

impl TableStructure {
    fn cell_at(&self, (grid_row, column): TableCellPosition) -> Option<&Range<Anchor>> {
        match grid_row.checked_sub(1) {
            None => self.header.get(column),
            Some(row) => self.rows.get(row)?.get(column),
        }
    }
}

/// The single-line editor mounted over a table cell.
struct ActiveTableCell {
    cell_range: Range<Anchor>,
    editor: Entity<Editor>,
    _subscriptions: Vec<Subscription>,
}

struct ActivePropertyEdit {
    frontmatter_range: Range<Anchor>,
    target: PropertyEditTarget,
    editor: Entity<Editor>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, PartialEq)]
enum PropertyEditTarget {
    /// Rewrites the value of the existing property line whose key this is.
    Value { key: String },
    /// The "Add property" key editor; committing inserts a `<key>: ` line
    /// before the closing delimiter.
    NewKey,
}

/// One `key: value` entry parsed from frontmatter for the Properties card.
struct FrontmatterProperty {
    key: String,
    /// Byte range of the raw value within the frontmatter source, starting
    /// right after the `:`/`=` separator so a rewrite replaces the padding
    /// too (mirroring how table cells rewrite between their pipes).
    value_span: Range<usize>,
    value: FrontmatterValue,
}

enum FrontmatterValue {
    /// Display text with surrounding quotes stripped.
    Scalar(String),
    /// A YAML block list or inline `[a, b]` array, rendered as pills.
    List(Vec<String>),
    /// A nested YAML mapping, summarized by its direct children as
    /// `key: value` pills (`key: …` when a child nests further). Edited only
    /// through the source view, since an in-place rewrite of the parent line
    /// would leave the children orphaned.
    Mapping(Vec<String>),
}

struct AppliedBlock {
    range: Range<Anchor>,
    source: String,
    kind: BlockRenderKind,
    height_estimate: u32,
    indent_columns: u32,
    /// True when the widget is placed below its source lines instead of
    /// replacing them — display math while its source is revealed.
    below: bool,
    /// A collapsed callout draws different content over identical source, so
    /// this has to take part in the reuse check or toggling one redraws
    /// nothing. Always false for every other block kind.
    collapsed: bool,
    block_id: CustomBlockId,
}

/// Whether live preview is currently rendering in this editor, considering
/// both the setting and the per-editor `ToggleLivePreview` override. The
/// quick action bar's source-mode button reflects and flips this.
pub fn is_live_preview_enabled(editor: &Editor, cx: &App) -> bool {
    editor
        .addon::<LivePreviewAddon>()
        .is_some_and(|addon| is_enabled(addon, cx))
}

/// Makes `editor` show its markdown fully rendered whenever it does not have
/// focus, and reveal source at the selection only while it does. Unfocused,
/// it also flows each paragraph as a renderer would, drawing a line break
/// inside one as a space; the buffer is never changed. A notebook markdown
/// cell uses this to show one editor as both its rendered and its editing
/// state.
///
/// Live preview attaches to an editor only after the editor's constructor has
/// returned, so this defers itself and may be called from that constructor.
/// It does nothing for an editor live preview is not attached to.
pub fn reveal_source_only_while_focused(
    editor: &Entity<Editor>,
    window: &mut Window,
    cx: &mut App,
) {
    let editor = editor.downgrade();
    window.defer(cx, move |window, cx| {
        editor
            .update(cx, |editor, cx| {
                let focused = editor.focus_handle(cx).is_focused(window);
                let Some(addon) = editor.addon_mut::<LivePreviewAddon>() else {
                    return;
                };
                addon.reveal_requires_focus = true;
                addon.focused = focused;
                apply_decorations(editor, cx);
            })
            .ok();
    });
}

fn is_enabled(addon: &LivePreviewAddon, cx: &App) -> bool {
    addon
        .enabled_override
        .unwrap_or_else(|| MarkdownLivePreviewSettings::get_global(cx).enabled)
}

fn recompute(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(addon) = editor.addon::<LivePreviewAddon>() else {
        return;
    };
    let enabled = is_enabled(addon, cx);

    let markers = if enabled && !editor.read_only(cx) {
        extract_markers(editor, cx).map(|mut markers| {
            attach_citation_rendering(&mut markers, editor, cx);
            Arc::new(markers)
        })
    } else {
        None
    };

    let Some(addon) = editor.addon_mut::<LivePreviewAddon>() else {
        return;
    };
    addon.markers = markers.clone();
    apply_note_font(editor, markers.is_some(), cx);
    apply_emphasis_highlights(editor, markers.as_deref(), cx);
    apply_heading_line_styles(editor, markers.as_deref(), cx);
    apply_decorations(editor, cx);
}

/// Namespaces within `HighlightKey::MarkdownLivePreview`, one per decoration
/// kind so each can be written and cleared independently of the others.
// Apply plain text first so overlapping preview styles can override it.
const PLAIN: usize = 0;
const STRIKE: usize = 1;
const ITALIC: usize = 2;
const BOLD: usize = 3;
const LINK: usize = 4;
const DEFINITION: usize = 5;
const ORDERED_MARKER: usize = 6;
const CITATION: usize = 7;
const HIGHLIGHT: usize = 8;
const TAG: usize = 9;
const CITATION_UNKNOWN: usize = 10;
const CODE: usize = 11;
/// One key per entry of `HIGHLIGHT_COLORS`, from here up.
const COLORED_HIGHLIGHT_BASE: usize = 12;
const HEADING_STYLE_BASE: usize = 100;

/// Obsidian's colored highlights: `==🔵text==` is blue. Each entry is the emoji
/// that pick a color, and its hue in degrees. Yellow is absent from the hues
/// because it is the color a plain `==text==` already has.
const HIGHLIGHT_COLORS: [([char; 2], f32); 5] = [
    (['🔴', '🟥'], 0.),
    (['🟠', '🟧'], 28.),
    (['🟢', '🟩'], 140.),
    (['🔵', '🟦'], 215.),
    (['🟣', '🟪'], 275.),
];
const YELLOW_HIGHLIGHT_EMOJI: [char; 2] = ['🟡', '🟨'];

/// The color a highlight's leading emoji picks, as an index into
/// `HIGHLIGHT_COLORS` or `None` for yellow, and how many bytes of `inner` the
/// emoji and the space after it take up. `None` when `inner` names no color,
/// or is nothing but the emoji, which concealing would make vanish.
fn highlight_color(inner: &str) -> Option<(Option<usize>, usize)> {
    let emoji = inner.chars().next()?;
    let color = HIGHLIGHT_COLORS
        .iter()
        .position(|(emojis, _)| emojis.contains(&emoji));
    if color.is_none() && !YELLOW_HIGHLIGHT_EMOJI.contains(&emoji) {
        return None;
    }
    let body = inner[emoji.len_utf8()..].trim_start();
    (!body.is_empty()).then_some((color, inner.len() - body.len()))
}

/// Emphasis spans get preview-like typography: the plain text color with true
/// bold/italic styling, overriding the theme's source-mode markup colors
/// (e.g. blue non-slanted italics, orange bold), plus a real line-through for
/// strikethrough, which themes color but never strike.
fn apply_emphasis_highlights(
    editor: &mut Editor,
    markers: Option<&MarkerSet>,
    cx: &mut Context<Editor>,
) {
    let text_color = cx.theme().colors().text;
    let accent_color = cx.theme().colors().text_accent;
    let muted_color = cx.theme().colors().text_muted;
    let citation_background = cx
        .theme()
        .colors()
        .editor_document_highlight_read_background;
    // A highlighter mark reads as a wash of color behind the text rather than
    // a chip, so it is the one decoration that wants a warm, saturated
    // background; deriving it from the theme's warning hue keeps it legible
    // in both Suzuri Light and Dark instead of pinning a yellow that only
    // works in one.
    let highlight_background = cx.theme().status().warning.opacity(0.28);
    let tag_background = cx.theme().status().info_background;
    // Same pill the markdown preview draws for inline code.
    let code_background = cx.theme().colors().editor_foreground.opacity(0.08);
    let error_color = cx.theme().status().error;

    // A cite key that resolves to no `.bib` entry is the kind of silent error
    // a submitted paper pays for, so it gets diagnostic styling. Only once
    // the project has a bibliography with entries, though: someone writing
    // `[@handle]` in a vault with no `.bib` is not citing anything.
    let bibliography = Bibliography::global(cx);
    let mut resolved_citations = markers.map(|markers| markers.citations.clone());
    let mut unknown_citations = markers.map(|_| Vec::new());
    if let Some(markers) = markers
        && (!markers.citations.is_empty() || !markers.bare_citations.is_empty())
        && bibliography.read(cx).has_entries()
    {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let bibliography = bibliography.read(cx);
        let resolves = |range: &Range<Anchor>| {
            let text: String = snapshot.text_for_range(range.clone()).collect();
            let key = text.strip_prefix('@').unwrap_or(&text);
            bibliography.contains_key(key)
        };
        let mut known = Vec::with_capacity(markers.citations.len());
        let mut unknown = Vec::new();
        for range in &markers.citations {
            if resolves(range) {
                known.push(range.clone());
            } else {
                unknown.push(range.clone());
            }
        }
        for range in &markers.bare_citations {
            if resolves(range) {
                known.push(range.clone());
            } else {
                unknown.push(range.clone());
            }
        }
        resolved_citations = Some(known);
        unknown_citations = Some(unknown);
    }

    let sets = [
        (
            PLAIN,
            markers.map(|markers| markers.false_emphasis.clone()),
            HighlightStyle {
                color: Some(text_color),
                font_style: Some(gpui::FontStyle::Normal),
                font_weight: Some(FontWeight::NORMAL),
                ..Default::default()
            },
        ),
        (
            STRIKE,
            markers.map(|markers| markers.strikethrough.clone()),
            HighlightStyle {
                strikethrough: Some(StrikethroughStyle {
                    thickness: gpui::px(1.),
                    color: None,
                }),
                ..Default::default()
            },
        ),
        (
            ITALIC,
            markers.map(|markers| markers.italic.clone()),
            HighlightStyle {
                color: Some(text_color),
                font_style: Some(gpui::FontStyle::Italic),
                ..Default::default()
            },
        ),
        (
            BOLD,
            markers.map(|markers| markers.bold.clone()),
            HighlightStyle {
                color: Some(text_color),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        ),
        (
            LINK,
            markers.map(|markers| markers.link_text.clone()),
            HighlightStyle {
                color: Some(accent_color),
                font_style: Some(gpui::FontStyle::Normal),
                ..Default::default()
            },
        ),
        (
            DEFINITION,
            markers.map(|markers| markers.definition_ranges.clone()),
            HighlightStyle {
                color: Some(muted_color),
                font_style: Some(gpui::FontStyle::Normal),
                ..Default::default()
            },
        ),
        (
            ORDERED_MARKER,
            markers.map(|markers| markers.ordered_markers.clone()),
            HighlightStyle {
                color: Some(text_color),
                ..Default::default()
            },
        ),
        (
            CITATION,
            resolved_citations,
            HighlightStyle {
                color: Some(accent_color),
                background_color: Some(citation_background),
                font_style: Some(gpui::FontStyle::Normal),
                ..Default::default()
            },
        ),
        (
            CITATION_UNKNOWN,
            unknown_citations,
            HighlightStyle {
                color: Some(error_color),
                background_color: Some(citation_background),
                font_style: Some(gpui::FontStyle::Normal),
                underline: Some(UnderlineStyle {
                    thickness: gpui::px(1.),
                    color: Some(error_color),
                    wavy: true,
                }),
                ..Default::default()
            },
        ),
        (
            HIGHLIGHT,
            markers.map(|markers| markers.highlights.clone()),
            HighlightStyle {
                color: Some(text_color),
                background_color: Some(highlight_background),
                ..Default::default()
            },
        ),
        (
            TAG,
            markers.map(|markers| markers.tags.clone()),
            HighlightStyle {
                color: Some(accent_color),
                background_color: Some(tag_background),
                font_style: Some(gpui::FontStyle::Normal),
                ..Default::default()
            },
        ),
        (
            CODE,
            markers.map(|markers| markers.code.clone()),
            HighlightStyle {
                color: Some(text_color),
                background_color: Some(code_background),
                ..Default::default()
            },
        ),
    ];
    // Suzuri's themes have no orange or purple to derive these from. At this
    // opacity one set of hues stays readable behind light and dark text alike.
    let colored_highlights = HIGHLIGHT_COLORS
        .iter()
        .enumerate()
        .map(|(color, (_, degrees))| {
            (
                COLORED_HIGHLIGHT_BASE + color,
                markers.map(|markers| markers.colored_highlights[color].clone()),
                HighlightStyle {
                    color: Some(text_color),
                    background_color: Some(gpui::hsla(degrees / 360., 0.85, 0.55, 0.3)),
                    ..Default::default()
                },
            )
        });
    for (key, ranges, style) in sets.into_iter().chain(colored_highlights) {
        match ranges {
            Some(ranges) if !ranges.is_empty() => {
                editor.highlight_text(HighlightKey::MarkdownLivePreview(key), ranges, style, cx);
            }
            _ => editor.clear_highlights(HighlightKey::MarkdownLivePreview(key), cx),
        }
    }

    let code_ranges = markers
        .map(|markers| markers.code.clone())
        .filter(|ranges| !ranges.is_empty());
    let family = code_ranges
        .is_some()
        .then(|| inline_code_font_family(cx))
        .flatten();
    let previous_family = editor
        .addon_mut::<LivePreviewAddon>()
        .and_then(|addon| std::mem::replace(&mut addon.code_font_family, family));
    if let Some(previous) = previous_family
        && family != Some(previous)
    {
        editor.clear_highlights(HighlightKey::Font(previous), cx);
    }
    if let (Some(family), Some(ranges)) = (family, code_ranges) {
        editor.highlight_text(
            HighlightKey::Font(family),
            ranges,
            HighlightStyle::default(),
            cx,
        );
    }
}

fn apply_heading_line_styles(
    editor: &mut Editor,
    markers: Option<&MarkerSet>,
    cx: &mut Context<Editor>,
) {
    for level in 1..=6 {
        let key = HighlightKey::MarkdownLivePreview(HEADING_STYLE_BASE + level as usize);
        let ranges = markers
            .map(|markers| {
                markers
                    .blocks
                    .iter()
                    .filter_map(|marker| {
                        matches!(marker.kind, BlockRenderKind::Heading { level: marker_level }
                            if marker_level == level)
                        .then(|| marker.range.clone())
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if ranges.is_empty() {
            editor.clear_highlights(key, cx);
            continue;
        }
        let heading_style = MarkdownLivePreviewSettings::get_global(cx)
            .heading_styles
            .for_level(level);
        editor.highlight_text(
            key,
            ranges.clone(),
            HighlightStyle {
                color: Some(if level == 6 {
                    cx.theme().colors().text_muted
                } else {
                    cx.theme().colors().text
                }),
                font_weight: Some(heading_style.font_weight),
                ..Default::default()
            },
            cx,
        );
        editor.style_lines(
            key,
            ranges,
            editor::display_map::LineStyle {
                font_scale: heading_style.font_size,
                line_height: heading_visual_rows(Some(level), cx),
            },
            cx,
        );
    }
}

/// Key range for the line styles of rows holding tall inline math, one key per
/// row height. `LineStyleMap` gives a row shared by several keys the style of
/// the lowest, so the key counts down from the end of the range as the height
/// grows: the tallest formula on a row decides its height. The range sits
/// above the heading keys, so a heading keeps its own line style.
const MATH_LINE_STYLE_START: usize = 200;
const MATH_LINE_STYLE_END: usize = 1000;
const MATH_LINE_MAX_STEPS: usize = MATH_LINE_STYLE_END - MATH_LINE_STYLE_START;
/// Row heights are rounded up to this fraction of a row, which bounds the
/// number of keys.
const MATH_LINE_STEPS_PER_ROW: f32 = 8.0;
/// Space a formula keeps from the rows around it, split above and below, in
/// ems of the buffer font.
/// Without it, a `\frac` just shorter than the line fits by the measure and
/// still paints edge to edge against its neighbours. Kept below what grows a
/// row for a plain subscript such as `x_{ij}`, so prose keeps an even pitch.
const MATH_ROW_CLEARANCE_EM: f32 = 0.1;

/// Grows each row holding a concealed inline formula that, with its
/// clearance, is taller than the line, such as a fraction or a matrix, so the
/// formula does not paint over or against the rows around it.
fn apply_math_line_styles(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(addon) = editor.addon::<LivePreviewAddon>() else {
        return;
    };
    let theme_settings = theme_settings::ThemeSettings::get_global(cx);
    // Every term of the ratio scales with the font size, so the settings'
    // size serves the minimap too, which shares this display map.
    let font_size = theme_settings.buffer_font_size(cx);
    let line_height = font_size * theme_settings.line_height();
    let mut desired: BTreeMap<usize, Vec<Range<Anchor>>> = BTreeMap::new();
    if let Some(cache) = cx.try_global::<MathCache>() {
        for (range, key) in &addon.concealed_math {
            let Some(MathEntry::Ready {
                baseline_fraction,
                width_em,
                height_em,
                ..
            }) = cache.entries.get(key)
            else {
                continue;
            };
            let layout =
                InlineMathLayout::new(*baseline_fraction, *width_em, *height_em, font_size, cx);
            let rows = (layout.element_height() + font_size * MATH_ROW_CLEARANCE_EM) / line_height;
            if !rows.is_finite() || rows <= 1.0 {
                continue;
            }
            let steps = ((rows * MATH_LINE_STEPS_PER_ROW).ceil() as usize).min(MATH_LINE_MAX_STEPS);
            desired
                .entry(MATH_LINE_STYLE_END - steps)
                .or_default()
                .push(range.clone());
        }
    }
    if desired == addon.math_line_styles {
        return;
    }
    let Some(addon) = editor.addon_mut::<LivePreviewAddon>() else {
        return;
    };
    let previous = std::mem::replace(&mut addon.math_line_styles, desired.clone());
    for key in previous.keys() {
        if !desired.contains_key(key) {
            editor.clear_highlights(HighlightKey::MarkdownLivePreview(*key), cx);
        }
    }
    for (key, ranges) in desired {
        let steps = MATH_LINE_STYLE_END - key;
        editor.style_lines(
            HighlightKey::MarkdownLivePreview(key),
            ranges,
            editor::display_map::LineStyle {
                font_scale: 1.0,
                line_height: steps as f32 / MATH_LINE_STEPS_PER_ROW,
            },
            cx,
        );
    }
}

/// A block widget `apply_decorations` wants on screen this pass, paired with
/// everything the reuse check compares against the block already applied
/// there.
struct DesiredBlock<'a> {
    marker: &'a BlockMarker,
    source: String,
    below: bool,
    collapsed: bool,
    /// What the cache held for an embed this pass. Not on `AppliedBlock`,
    /// because `source` already stands in for it in the reuse check.
    embed: Option<EmbedState>,
}

/// The source range that shows an inline marker's syntax when the selection
/// touches it: the marker's enclosing construct, or for list markers and the
/// like the marker itself.
fn inline_reveal_span(marker: &InlineMarker) -> &Range<Anchor> {
    match &marker.kind {
        InlineKind::Hide { reveal_span } => reveal_span,
        // Math reveals when the selection touches the formula, so putting
        // the cursor in it hands back the LaTeX to edit.
        InlineKind::Bullet
        | InlineKind::Checkbox { .. }
        | InlineKind::Footnote { .. }
        | InlineKind::Link { .. }
        | InlineKind::Citation { .. }
        | InlineKind::Math { .. } => &marker.range,
    }
}

/// Every marker's reveal span, resolved once per buffer version. Resolving
/// them is what made each mouse move of a drag cost time in proportion to the
/// whole file (#263).
struct RevealSpans {
    markers: Arc<MarkerSet>,
    edit_count: usize,
    inline: Vec<Range<usize>>,
    block_offsets: Vec<Range<usize>>,
    block_rows: Vec<Range<u32>>,
}

impl RevealSpans {
    fn new(markers: Arc<MarkerSet>, snapshot: &MultiBufferSnapshot) -> Self {
        let offsets = |range: &Range<Anchor>| {
            range.start.to_offset(snapshot).0..range.end.to_offset(snapshot).0
        };
        Self {
            inline: markers
                .inline
                .iter()
                .map(|marker| offsets(inline_reveal_span(marker)))
                .collect(),
            block_offsets: markers
                .blocks
                .iter()
                .map(|block| offsets(&block.range))
                .collect(),
            block_rows: markers
                .blocks
                .iter()
                .map(|block| {
                    block.range.start.to_point(snapshot).row..block.range.end.to_point(snapshot).row
                })
                .collect(),
            edit_count: snapshot.edit_count(),
            markers,
        }
    }

    fn is_current(&self, markers: &Arc<MarkerSet>, snapshot: &MultiBufferSnapshot) -> bool {
        Arc::ptr_eq(&self.markers, markers) && self.edit_count == snapshot.edit_count()
    }
}

/// Everything about the selection that `apply_decorations` acts on, as
/// indices into the marker set. Equal values mean equal decorations.
#[derive(Default, PartialEq)]
struct RevealedMarkers {
    inline: Vec<usize>,
    headings: Vec<usize>,
    blocks: Vec<usize>,
    reveals_source: bool,
}

impl RevealedMarkers {
    fn new(editor: &Editor, spans: &RevealSpans, snapshot: &MultiBufferSnapshot) -> Self {
        if !editor_reveals_source(editor) {
            return Self::default();
        }
        let selections = selection_offset_ranges(editor, snapshot);
        let rows = selection_row_ranges(editor, snapshot);
        let touched = |spans: &[Range<usize>]| {
            spans
                .iter()
                .enumerate()
                .filter(|(_, span)| touches_selection(&selections, span))
                .map(|(index, _)| index)
                .collect()
        };
        Self {
            inline: touched(&spans.inline),
            headings: if editor.selection_is_from_search() {
                Vec::new()
            } else {
                touched(&spans.block_offsets)
            },
            blocks: spans
                .block_rows
                .iter()
                .enumerate()
                .filter(|(_, block)| rows_intersect(&rows, block.start, block.end))
                .map(|(index, _)| index)
                .collect(),
            reveals_source: true,
        }
    }
}

struct AppliedReveal {
    spans: RevealSpans,
    revealed: RevealedMarkers,
}

fn touches_selection(selections: &[Range<usize>], span: &Range<usize>) -> bool {
    selections
        .iter()
        .any(|selection| selection.start <= span.end && span.start <= selection.end)
}

fn has_search_matches(editor: &Editor) -> bool {
    editor.has_background_highlights(HighlightKey::BufferSearchHighlights)
}

fn editor_reveals_source(editor: &Editor) -> bool {
    editor
        .addon::<LivePreviewAddon>()
        .is_none_or(|addon| !addon.reveal_requires_focus || addon.focused)
}

/// Whether the current selection calls for other decorations than the ones
/// `apply_decorations` last applied. Runs for every mouse move of a drag, and
/// a mouse can send a thousand of those a second.
fn selection_changes_decorations(editor: &mut Editor, cx: &mut Context<Editor>) -> bool {
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let Some(addon) = editor.addon::<LivePreviewAddon>() else {
        return false;
    };
    let (Some(markers), Some(applied)) = (&addon.markers, &addon.applied_reveal) else {
        return true;
    };
    // An explicitly revealed block is hidden again by moving away from it.
    if addon.source_revealed.is_some() || !applied.spans.is_current(markers, &snapshot) {
        return true;
    }
    if RevealedMarkers::new(editor, &applied.spans, &snapshot) != applied.revealed {
        return true;
    }
    // The editor removes widgets on its own: a vertical motion the ones it is
    // about to enter, even if it then stops short of them, and a search the one
    // it puts the selection in. Whatever still belongs on screen is put back
    // here. Looking a widget up is slow enough that a drag cannot check all.
    let selection_ends = selection_row_ranges(editor, &snapshot)
        .into_iter()
        .flat_map(|rows| [rows.start..rows.start, rows.end..rows.end])
        .collect::<Vec<_>>();
    let removable_blocks = addon
        .applied_blocks
        .iter()
        .filter(|block| {
            matches!(block.kind, BlockRenderKind::Markdown) && !block.below
                || rows_intersect(
                    &selection_ends,
                    block.range.start.to_point(&snapshot).row,
                    block.range.end.to_point(&snapshot).row,
                )
        })
        .map(|block| block.block_id)
        .collect::<Vec<_>>();
    removable_blocks
        .into_iter()
        .any(|block_id| editor.row_for_block(block_id, cx).is_none())
}

fn apply_decorations(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(addon) = editor.addon_mut::<LivePreviewAddon>() else {
        return;
    };
    #[cfg(test)]
    {
        addon.decoration_passes += 1;
    }
    let markers = addon.markers.clone();
    let image_cache = addon.image_cache.clone();
    let callout_collapse = addon.callout_collapse.clone();
    let applied_blocks = std::mem::take(&mut addon.applied_blocks);
    let mut markdown_blocks = std::mem::take(&mut addon.markdown_blocks);

    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let Some(markers) = markers else {
        clear_decorations(editor, applied_blocks, cx);
        return;
    };
    let spans = RevealSpans::new(markers.clone(), &snapshot);
    let revealed = RevealedMarkers::new(editor, &spans, &snapshot);
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.applied_reveal = Some(AppliedReveal { spans, revealed });
    }

    let markdown_ranges = markers
        .blocks
        .iter()
        .filter_map(|marker| {
            matches!(marker.kind, BlockRenderKind::Markdown).then(|| {
                (
                    marker.range.start.to_offset(&snapshot).0,
                    marker.range.end.to_offset(&snapshot).0,
                )
            })
        })
        .collect::<HashSet<_>>();
    markdown_blocks.retain(|range, _| markdown_ranges.contains(range));

    // Session restore can resurrect concealments saved as folds by older
    // builds as plain `⋯` folds this addon does not own; heal them whenever
    // decorations refresh.
    remove_stale_restored_folds(editor, cx);

    let reveals_source = editor_reveals_source(editor);
    let selection_rows = if reveals_source {
        selection_row_ranges(editor, &snapshot)
    } else {
        Vec::new()
    };
    let source_revealed = editor
        .addon::<LivePreviewAddon>()
        .and_then(|addon| {
            addon
                .revealed_for_edit
                .take()
                .or_else(|| addon.source_revealed.clone())
        })
        .filter(|revealed| {
            let start = revealed.start.to_point(&snapshot).row;
            let end = revealed.end.to_point(&snapshot).row;
            rows_intersect(&selection_rows, start, end)
        })
        .or_else(|| {
            // The editor can neither highlight a match inside a widget nor
            // scroll to it, so a search shows the source instead.
            if !editor.selection_is_from_search() || !has_search_matches(editor) {
                return None;
            }
            markers
                .blocks
                .iter()
                .find(|block| {
                    matches!(
                        block.kind,
                        BlockRenderKind::Table(_)
                            | BlockRenderKind::Image { .. }
                            | BlockRenderKind::Frontmatter
                    ) && rows_intersect(
                        &selection_rows,
                        block.range.start.to_point(&snapshot).row,
                        block.range.end.to_point(&snapshot).row,
                    )
                })
                .map(|block| block.range.clone())
        });
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.source_revealed = source_revealed.clone();
    }
    let selection_offsets = if reveals_source {
        selection_offset_ranges(editor, &snapshot)
    } else {
        Vec::new()
    };
    let base_directory = buffer_base_directory(editor, cx);
    let project = editor.project().cloned();

    // --- Inline concealments ---

    let weak_editor = cx.weak_entity();
    let mut concealments = Vec::new();
    let mut concealed_math = Vec::new();
    for marker in &markers.inline {
        let start = marker.range.start.to_point(&snapshot);
        let end = marker.range.end.to_point(&snapshot);
        if start >= end {
            continue;
        }
        // Per-token: the rest of the line stays rendered.
        let span = inline_reveal_span(marker);
        let span = span.start.to_offset(&snapshot).0..span.end.to_offset(&snapshot).0;
        let revealed = touches_selection(&selection_offsets, &span);
        if revealed {
            continue;
        }
        // Start the render here rather than in the placeholder closure, which
        // runs every frame; by the time it draws, the cache holds at least a
        // pending entry.
        if let InlineKind::Math { source, style } = &marker.kind {
            let key = MathKey {
                source: source.clone(),
                style: *style,
            };
            request_math_render(key.clone(), cx);
            concealed_math.push((marker.range.clone(), key));
        }
        concealments.push(Concealment {
            range: marker.range.clone(),
            placeholder: fold_placeholder(marker, weak_editor.clone()),
            content_key: marker_content_key(&marker.kind),
        });
    }
    for block in &markers.blocks {
        let BlockRenderKind::Heading { level } = block.kind else {
            continue;
        };
        let start = block.range.start.to_offset(&snapshot).0;
        let end = block.range.end.to_offset(&snapshot).0;
        let source: String = snapshot
            .text_for_range(MultiBufferOffset(start)..MultiBufferOffset(end))
            .collect();
        let (_, content_start) = atx_heading_marker_offsets(&source, level);
        if content_start == 0 {
            continue;
        }
        let revealed = !editor.selection_is_from_search()
            && touches_selection(&selection_offsets, &(start..end));
        if revealed {
            continue;
        }
        let marker_range = snapshot.anchor_before(MultiBufferOffset(start))
            ..snapshot.anchor_after(MultiBufferOffset(start + content_start));
        let marker = InlineMarker {
            range: marker_range,
            kind: InlineKind::Hide {
                reveal_span: block.range.clone(),
            },
        };
        concealments.push(Concealment {
            range: marker.range.clone(),
            placeholder: fold_placeholder(&marker, weak_editor.clone()),
            content_key: 0,
        });
    }
    // An editor standing in for a rendered document flows a paragraph the
    // way a renderer does, so a hard-wrapped one fills the width instead of
    // keeping its source's short lines. Nothing in the buffer changes, and
    // the lines come back the moment the editor is focused for editing.
    if !reveals_source {
        let mut taken: Vec<Range<usize>> = concealments
            .iter()
            .map(|concealment| {
                concealment.range.start.to_offset(&snapshot).0
                    ..concealment.range.end.to_offset(&snapshot).0
            })
            .collect();
        taken.sort_by_key(|range| range.start);
        // A paragraph can hold lines a widget stands in for (display math
        // written without blank lines around it, an image on its own line),
        // and those keep their rows.
        let block_rows: Vec<Range<u32>> = markers
            .blocks
            .iter()
            .map(|block| {
                block.range.start.to_point(&snapshot).row..block.range.end.to_point(&snapshot).row
            })
            .collect();
        for soft_break in &markers.soft_breaks {
            let start = soft_break.start.to_offset(&snapshot).0;
            let end = soft_break.end.to_offset(&snapshot).0;
            let index = taken.partition_point(|range| range.end <= start);
            if start >= end || taken.get(index).is_some_and(|range| range.start < end) {
                continue;
            }
            let start_row = soft_break.start.to_point(&snapshot).row;
            let end_row = soft_break.end.to_point(&snapshot).row;
            if rows_intersect(&block_rows, start_row, end_row) {
                continue;
            }
            concealments.push(Concealment {
                range: soft_break.clone(),
                placeholder: soft_break_placeholder(),
                content_key: SOFT_BREAK_CONTENT_KEY,
            });
        }
    }
    editor.set_concealments(TypeId::of::<LivePreviewFoldTag>(), concealments, cx);
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.concealed_math = concealed_math;
    }
    apply_math_line_styles(editor, cx);

    // --- Block widgets ---

    let mut desired_blocks: HashMap<(usize, usize), DesiredBlock<'_>> = HashMap::default();
    for marker in &markers.blocks {
        if matches!(marker.kind, BlockRenderKind::Heading { .. }) {
            continue;
        }
        let start = marker.range.start.to_point(&snapshot);
        let end = marker.range.end.to_point(&snapshot);
        if start > end {
            continue;
        }
        let mut below = false;
        if rows_intersect(&selection_rows, start.row, end.row) {
            // Interactive widgets reveal source only through their explicit controls.
            let keeps_widget_when_selected = matches!(
                marker.kind,
                BlockRenderKind::Table(_)
                    | BlockRenderKind::Image { .. }
                    | BlockRenderKind::Frontmatter
            );
            let explicitly_revealed = source_revealed.as_ref().is_some_and(|revealed| {
                let revealed_start = revealed.start.to_point(&snapshot).row;
                let revealed_end = revealed.end.to_point(&snapshot).row;
                revealed_start <= end.row && start.row <= revealed_end
            });
            if matches!(marker.kind, BlockRenderKind::Math { .. }) {
                // Editing display math keeps the rendering on screen: the
                // widget moves below the revealed source and live-updates
                // as the formula is typed, following Obsidian.
                below = true;
            } else if !keeps_widget_when_selected || explicitly_revealed {
                continue;
            }
        }
        let start_offset = marker.range.start.to_offset(&snapshot);
        let end_offset = marker.range.end.to_offset(&snapshot);
        let mut source: String = snapshot.text_for_range(start_offset..end_offset).collect();
        if source.trim().is_empty() {
            continue;
        }
        // The widget renders its slice as a document of its own, where a
        // list item's indentation reads differently: four columns turn a
        // nested fenced code block into an indented one, fences and all.
        // The widget is already drawn at the block's indent, so drop it.
        if matches!(marker.kind, BlockRenderKind::Markdown) {
            source = dedent_block_source(&source, marker.indent_columns);
        }
        // Reference links/images inside a widget resolve against the whole
        // document's definitions, which live outside the widget's slice.
        if matches!(
            marker.kind,
            BlockRenderKind::Markdown
                | BlockRenderKind::Image { .. }
                | BlockRenderKind::Callout { .. }
        ) && !markers.definitions.is_empty()
        {
            source.push_str("\n\n");
            source.push_str(&markers.definitions);
        }
        // The reuse check below compares sources, so the rendered entries
        // ride along: a newly cited work or a style change re-renders.
        if let BlockRenderKind::References { items, note } = &marker.kind {
            for (_, text) in items {
                source.push('\n');
                source.push_str(text);
            }
            if let Some(note) = note {
                source.push('\n');
                source.push_str(&note.text);
                source.push('\n');
                source.push_str(&note.url);
            }
        }
        let embed = match &marker.kind {
            BlockRenderKind::Embed { target, section } => {
                let state = embed_state(
                    EmbedKey {
                        source_directory: base_directory.clone(),
                        target: target.clone(),
                        section: section.clone(),
                    },
                    project.clone(),
                    weak_editor.clone(),
                    cx,
                );
                // Whichever editor asked for the note first is the only one
                // told when it arrives, so the others keep looking.
                if matches!(state, EmbedState::Loading)
                    && let Some(addon) = editor.addon_mut::<LivePreviewAddon>()
                {
                    addon.applied_reveal = None;
                }
                source = state.reuse_key();
                Some(state)
            }
            _ => None,
        };
        // What the reader last asked for wins over what the `+`/`-` in the
        // syntax asked for.
        let collapsed = match &marker.kind {
            BlockRenderKind::Callout { collapse, .. } => callout_collapse
                .iter()
                .find(|(range, _)| range.start.to_offset(&snapshot) == start_offset)
                .map_or(collapse.unwrap_or(false), |(_, collapsed)| *collapsed),
            _ => false,
        };
        desired_blocks.insert(
            (start_offset.0, end_offset.0),
            DesiredBlock {
                marker,
                source,
                below,
                collapsed,
                embed,
            },
        );
    }
    let mut block_autoscroll = None;

    let mounted_block_ids = applied_blocks
        .iter()
        .filter_map(|block| {
            editor
                .row_for_block(block.block_id, cx)
                .is_some()
                .then_some(block.block_id)
        })
        .collect::<HashSet<_>>();
    let mut new_applied_blocks = Vec::new();
    let mut block_ids_to_remove = HashSet::default();
    for applied in applied_blocks {
        let start = applied.range.start.to_offset(&snapshot).0;
        let end = applied.range.end.to_offset(&snapshot).0;
        let key = (start, end);
        let keep = mounted_block_ids.contains(&applied.block_id)
            && desired_blocks.get(&key).is_some_and(|desired| {
                desired.source == applied.source
                    && desired.below == applied.below
                    && desired.collapsed == applied.collapsed
                    && desired.marker.kind == applied.kind
                    && desired.marker.height_estimate == applied.height_estimate
                    && desired.marker.indent_columns == applied.indent_columns
            });
        if keep {
            desired_blocks.remove(&key);
            new_applied_blocks.push(applied);
            continue;
        }

        block_ids_to_remove.insert(applied.block_id);
    }

    let mut blocks_to_insert = Vec::new();
    let mut pending_applied = Vec::new();
    // The language registry lets rendered code blocks (and code spans in
    // tables/quotes) get syntax highlighting.
    let language_registry = editor
        .buffer()
        .read(cx)
        .as_singleton()
        .and_then(|buffer| buffer.read(cx).language_registry());
    for DesiredBlock {
        marker,
        source,
        below,
        collapsed,
        embed,
    } in desired_blocks.into_values()
    {
        let render = match &marker.kind {
            BlockRenderKind::Heading { .. } => {
                debug_assert!(false, "headings use native line typography");
                continue;
            }
            BlockRenderKind::Markdown => {
                let key = (
                    marker.range.start.to_offset(&snapshot).0,
                    marker.range.end.to_offset(&snapshot).0,
                );
                if !markdown_blocks
                    .get(&key)
                    .is_some_and(|(cached_source, _, _)| cached_source == &source)
                {
                    let markdown = cx.new(|cx| {
                        Markdown::new_with_options(
                            SharedString::from(source.clone()),
                            language_registry.clone(),
                            None,
                            markdown::MarkdownOptions {
                                parse_html: true,
                                render_mermaid_diagrams: true,
                                ..Default::default()
                            },
                            cx,
                        )
                    });
                    let subscription = cx.observe(&markdown, |editor, _, cx| {
                        apply_decorations(editor, cx);
                    });
                    markdown_blocks.insert(key, (source.clone(), markdown, subscription));
                }
                let Some((_, markdown, _)) = markdown_blocks.get(&key) else {
                    continue;
                };
                // A fresh Markdown entity is empty until its background parse
                // finishes. Keep source visible rather than collapsing the block
                // for a frame, and retain parsed content while editing its source.
                if markdown.read(cx).is_parsing() {
                    continue;
                }
                let markdown = markdown.clone();
                render_markdown_block(
                    markdown,
                    weak_editor.clone(),
                    marker.range.clone(),
                    base_directory.clone(),
                    marker.indent_columns,
                    image_cache.clone(),
                    diagram_tab::mermaid_diagram_source(&source),
                )
            }
            BlockRenderKind::Table(structure) => {
                let cell_markdown = |text: &str, cx: &mut Context<Editor>| {
                    cx.new(|cx| {
                        // A pipe table row cannot contain a newline, so `<br>`
                        // is the only way to break a line inside a cell; that
                        // needs the HTML parser other blocks already enable.
                        Markdown::new_with_options(
                            SharedString::from(text.to_string()),
                            language_registry.clone(),
                            None,
                            markdown::MarkdownOptions {
                                parse_html: true,
                                ..Default::default()
                            },
                            cx,
                        )
                    })
                };
                let cell_pieces = |range: &Range<Anchor>, cx: &mut Context<Editor>| {
                    let start = range.start.to_offset(&snapshot);
                    let end = range.end.to_offset(&snapshot);
                    let text: String = snapshot.text_for_range(start..end).collect();
                    let (text, rewrites) = rewrite_wikilinks_as_links(text.trim());
                    let rewrites: Arc<[WikilinkRewrite]> = rewrites.into();
                    split_cell_math(&text)
                        .into_iter()
                        .map(|piece| match piece {
                            CellSegment::Text {
                                text,
                                start,
                                space_before,
                                space_after,
                            } => CellPiece::Text {
                                markdown: cell_markdown(text, cx),
                                start,
                                rewrites: rewrites.clone(),
                                space_before,
                                space_after,
                            },
                            CellSegment::Math { source, end } => {
                                let key = MathKey {
                                    source: SharedString::from(source.to_string()),
                                    style: MathStyle::Inline,
                                };
                                request_math_render(key.clone(), cx);
                                CellPiece::Math {
                                    key,
                                    source_end: offset_before_rewrites(&rewrites, end),
                                }
                            }
                        })
                        .collect::<Vec<_>>()
                };
                let header_markdown: Vec<Vec<CellPiece>> = structure
                    .header
                    .iter()
                    .map(|range| cell_pieces(range, cx))
                    .collect();
                let rows_markdown: Vec<Vec<Vec<CellPiece>>> = structure
                    .rows
                    .iter()
                    .map(|row| row.iter().map(|range| cell_pieces(range, cx)).collect())
                    .collect();
                let column_metrics = table_column_metrics(structure, &snapshot);
                render_table_block(
                    structure.clone(),
                    header_markdown,
                    rows_markdown,
                    column_metrics,
                    weak_editor.clone(),
                    marker.range.clone(),
                    marker.indent_columns,
                )
            }
            BlockRenderKind::Image {
                display_width,
                destination,
                alt,
            } => {
                let markdown = cx.new(|cx| {
                    Markdown::new_with_options(
                        SharedString::from(source.clone()),
                        language_registry.clone(),
                        None,
                        markdown::MarkdownOptions {
                            parse_html: true,
                            render_mermaid_diagrams: true,
                            ..Default::default()
                        },
                        cx,
                    )
                });
                render_image_block(
                    markdown,
                    weak_editor.clone(),
                    marker.range.clone(),
                    base_directory.clone(),
                    marker.indent_columns,
                    *display_width,
                    destination.clone(),
                    SharedString::from(alt.clone()),
                    image_cache.clone(),
                )
            }
            BlockRenderKind::Rule => render_rule_block(
                weak_editor.clone(),
                marker.range.clone(),
                marker.indent_columns,
            ),
            BlockRenderKind::References { items, note } => render_references_block(
                weak_editor.clone(),
                marker.range.clone(),
                plain_heading_text(source.lines().next().unwrap_or_default()),
                items.clone(),
                note.clone(),
                marker.indent_columns,
            ),
            BlockRenderKind::Frontmatter => {
                render_frontmatter_block(weak_editor.clone(), marker.range.clone(), source.clone())
            }
            BlockRenderKind::Embed { target, section } => {
                let state = embed.unwrap_or(EmbedState::Missing);
                let body = match &state {
                    EmbedState::Ready { body, .. } => Some(cx.new(|cx| {
                        Markdown::new_with_options(
                            SharedString::from(wikilink_link_text(body).into_owned()),
                            language_registry.clone(),
                            None,
                            markdown::MarkdownOptions {
                                parse_html: true,
                                render_mermaid_diagrams: true,
                                ..Default::default()
                            },
                            cx,
                        )
                    })),
                    EmbedState::Loading | EmbedState::Missing => None,
                };
                let label = match section {
                    Some(section) => format!("{target} › {section}"),
                    None => target.clone(),
                };
                let image_base_directory = state.image_base_directory(base_directory.as_deref());
                render_embed_block(
                    state,
                    SharedString::from(label),
                    body,
                    weak_editor.clone(),
                    marker.range.clone(),
                    image_base_directory,
                    marker.indent_columns,
                    image_cache.clone(),
                )
            }
            BlockRenderKind::Callout {
                kind,
                title,
                collapse,
                syntax,
            } => {
                // Like a table cell, the body renders through the markdown
                // crate, which has no wikilink syntax — so `[[Note]]` would
                // otherwise reach the screen with its brackets on.
                let body_source = match syntax {
                    CalloutSyntax::Quote => callout_body(&source),
                    CalloutSyntax::QuartoDiv { title_from_heading } => {
                        quarto_callout_body(&source, *title_from_heading)
                    }
                };
                let body_source = callout_markdown(&body_source);
                let title_text = SharedString::from(title.clone());
                let title = cx.new(|cx| {
                    Markdown::new(
                        SharedString::from(callout_markdown(&inline_only_markdown(title))),
                        language_registry.clone(),
                        None,
                        cx,
                    )
                });
                let body = (!collapsed && !body_source.trim().is_empty()).then(|| {
                    cx.new(|cx| {
                        Markdown::new_with_options(
                            SharedString::from(body_source),
                            language_registry.clone(),
                            None,
                            markdown::MarkdownOptions {
                                parse_html: true,
                                render_mermaid_diagrams: true,
                                ..Default::default()
                            },
                            cx,
                        )
                    })
                });
                render_callout_block(
                    *kind,
                    title_text,
                    title,
                    body,
                    weak_editor.clone(),
                    marker.range.clone(),
                    base_directory.clone(),
                    marker.indent_columns,
                    image_cache.clone(),
                    collapse.is_some(),
                    collapsed,
                )
            }
            BlockRenderKind::Math { source } => {
                request_math_render(
                    MathKey {
                        source: SharedString::from(source.clone()),
                        style: MathStyle::Display,
                    },
                    cx,
                );
                render_math_block(
                    weak_editor.clone(),
                    marker.range.clone(),
                    SharedString::from(source.clone()),
                    below,
                    marker.indent_columns,
                )
            }
        };
        let placement = if below {
            BlockPlacement::Below(marker.range.end)
        } else {
            BlockPlacement::Replace(marker.range.start..=marker.range.end)
        };
        blocks_to_insert.push(BlockProperties {
            placement,
            height: Some(marker.height_estimate),
            style: BlockStyle::Flex,
            render: clip_block_to_text_area(render, weak_editor.clone()),
            priority: 0,
        });
        pending_applied.push((
            marker.range.clone(),
            source,
            below,
            collapsed,
            marker.kind.clone(),
            marker.height_estimate,
            marker.indent_columns,
        ));
    }

    if !block_ids_to_remove.is_empty() {
        let autoscroll = if blocks_to_insert.is_empty() {
            block_autoscroll.take()
        } else {
            None
        };
        editor.remove_blocks(block_ids_to_remove, autoscroll, cx);
    }
    if !blocks_to_insert.is_empty() {
        let block_ids = editor.insert_blocks(blocks_to_insert, block_autoscroll.take(), cx);
        for ((range, source, below, collapsed, kind, height_estimate, indent_columns), block_id) in
            pending_applied.into_iter().zip(block_ids)
        {
            new_applied_blocks.push(AppliedBlock {
                range,
                source,
                kind,
                height_estimate,
                indent_columns,
                below,
                collapsed,
                block_id,
            });
        }
    }

    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.applied_blocks = new_applied_blocks;
        addon.markdown_blocks = markdown_blocks;
    }
}

/// `Flex` blocks span the gutter and scroll horizontally with the text, and
/// the editor paints them after the line numbers without the text area's
/// clip. Content scrolled left would cover the gutter (#149), so clip each
/// block where the editor clips its text lines.
fn clip_block_to_text_area(render: RenderBlock, editor: WeakEntity<Editor>) -> RenderBlock {
    Arc::new(move |block_cx| {
        let child = render(block_cx);
        let gutter_width = block_cx.margins.gutter.width;
        let text_left = editor.upgrade().and_then(|editor| {
            editor
                .read(block_cx.app)
                .last_bounds()
                .map(|bounds| bounds.left() + gutter_width)
        });
        match text_left {
            Some(text_left) => ClipLeft { text_left, child }.into_any_element(),
            None => child,
        }
    })
}

struct ClipLeft {
    text_left: gpui::Pixels,
    child: gpui::AnyElement,
}

impl ClipLeft {
    fn mask(&self, window: &Window) -> gpui::ContentMask<gpui::Pixels> {
        let mut bounds = window.content_mask().bounds;
        let right = bounds.right();
        bounds.origin.x = bounds.origin.x.max(self.text_left);
        bounds.size.width = (right - bounds.origin.x).max(gpui::Pixels::ZERO);
        gpui::ContentMask { bounds }
    }
}

impl gpui::Element for ClipLeft {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    // The mask also applies here so the clipped part's hitboxes leave
    // clicks on the gutter to the gutter.
    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mask = self.mask(window);
        window.with_content_mask(Some(mask), |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mask = self.mask(window);
        window.with_content_mask(Some(mask), |window| self.child.paint(window, cx));
    }
}

/// Sessions saved before concealment folds were excluded from persistence
/// restore them as plain `⋯` folds this addon does not own; remove any
/// untagged fold that sits exactly on a marker range.
fn remove_stale_restored_folds(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(markers) = editor
        .addon::<LivePreviewAddon>()
        .and_then(|addon| addon.markers.clone())
    else {
        return;
    };
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let untagged: Vec<Range<MultiBufferOffset>> = editor
        .display_snapshot(cx)
        .folds_in_range(MultiBufferOffset(0)..snapshot.len())
        .filter(|fold| fold.placeholder.type_tag.is_none())
        .map(|fold| fold.range.start.to_offset(&snapshot)..fold.range.end.to_offset(&snapshot))
        .collect();
    if untagged.is_empty() {
        return;
    }

    let marker_offsets: HashSet<(usize, usize)> = markers
        .inline
        .iter()
        .map(|marker| {
            (
                marker.range.start.to_offset(&snapshot).0,
                marker.range.end.to_offset(&snapshot).0,
            )
        })
        .collect();
    let stale: Vec<Range<MultiBufferOffset>> = untagged
        .into_iter()
        .filter(|range| marker_offsets.contains(&(range.start.0, range.end.0)))
        .collect();
    if !stale.is_empty() {
        editor.unfold_ranges(&stale, false, false, cx);
    }
}

fn clear_decorations(
    editor: &mut Editor,
    applied_blocks: Vec<AppliedBlock>,
    cx: &mut Context<Editor>,
) {
    editor.set_concealments(TypeId::of::<LivePreviewFoldTag>(), Vec::new(), cx);
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.concealed_math.clear();
        addon.applied_reveal = None;
    }
    apply_math_line_styles(editor, cx);
    if !applied_blocks.is_empty() {
        let block_ids = applied_blocks
            .into_iter()
            .map(|block| block.block_id)
            .collect();
        editor.remove_blocks(block_ids, None, cx);
    }
}

/// Inclusive row ranges covered by the current selections.
fn selection_row_ranges(editor: &Editor, snapshot: &MultiBufferSnapshot) -> Vec<Range<u32>> {
    let mut rows = Vec::new();
    for selection in editor.selections.disjoint_anchors().iter() {
        let range = selection.range();
        rows.push(range.start.to_point(snapshot).row..range.end.to_point(snapshot).row);
    }
    if let Some(pending) = editor.selections.pending_anchor() {
        let range = pending.range();
        rows.push(range.start.to_point(snapshot).row..range.end.to_point(snapshot).row);
    }
    rows
}

/// Selection ranges as offsets, including the pending mouse selection.
fn selection_offset_ranges(editor: &Editor, snapshot: &MultiBufferSnapshot) -> Vec<Range<usize>> {
    let mut offsets = Vec::new();
    for selection in editor.selections.disjoint_anchors().iter() {
        let range = selection.range();
        offsets.push(range.start.to_offset(snapshot).0..range.end.to_offset(snapshot).0);
    }
    if let Some(pending) = editor.selections.pending_anchor() {
        let range = pending.range();
        offsets.push(range.start.to_offset(snapshot).0..range.end.to_offset(snapshot).0);
    }
    offsets
}

fn rows_intersect(selection_rows: &[Range<u32>], start_row: u32, end_row: u32) -> bool {
    selection_rows
        .iter()
        .any(|rows| rows.start <= end_row && start_row <= rows.end)
}

/// Identity of a rendered formula. Two formulas that agree on every field
/// rasterize identically, so the cache is shared across editors: the same
/// equation in two panes is typeset once.
/// Drops the cached transclusions a set of changed notes invalidates, and
/// reports whether anything was dropped. Creating a note also drops every
/// `Missing` entry: that creation may be exactly what an unresolved target
/// was waiting for.
fn evict_embeds(changed: &[PathBuf], note_created: bool, cx: &mut App) -> bool {
    let cache = cx.default_global::<EmbedCache>();
    let before = cache.entries.len();
    cache.entries.retain(|_, entry| match entry {
        EmbedEntry::Ready { absolute, .. } => !changed.contains(absolute),
        EmbedEntry::Missing => !note_created,
        EmbedEntry::Pending => true,
    });
    cache.entries.len() != before
}

/// Identifies one note transclusion's content. The embedding note's folder
/// takes part in the key so that two vaults open at once, each with their own
/// `Index.md`, do not share an entry.
#[derive(Clone, PartialEq, Eq, Hash)]
struct EmbedKey {
    source_directory: Option<PathBuf>,
    target: String,
    section: Option<String>,
}

enum EmbedEntry {
    Pending,
    /// The target resolved and loaded. `absolute` is kept so a change on disk
    /// can evict exactly this entry, and `path` so the card's header can open
    /// the note it is showing.
    Ready {
        body: SharedString,
        path: ProjectPath,
        absolute: PathBuf,
    },
    /// No note in the project answers to this target.
    Missing,
}

/// Loaded transclusions, shared across editors: the same note embedded from
/// two places is read once. Entries are evicted when their file changes on
/// disk, and every `Missing` entry is dropped whenever a markdown file is
/// created, since that creation may be what the target was waiting for.
#[derive(Default)]
struct EmbedCache {
    entries: HashMap<EmbedKey, EmbedEntry>,
}

impl gpui::Global for EmbedCache {}

/// What `apply_decorations` found in the cache for one embed, carried to the
/// render closure. Distinct from [`EmbedEntry`] because the widget needs an
/// owned snapshot, not a borrow of the global.
#[derive(Clone, PartialEq)]
enum EmbedState {
    Loading,
    Missing,
    Ready {
        body: SharedString,
        path: ProjectPath,
        absolute: PathBuf,
    },
}

impl EmbedState {
    /// A string standing in for the block's source in the reuse check. An
    /// embed draws the note it points at, not the `![[..]]` that points
    /// there, so a load finishing after the block was inserted has to change
    /// this or the new content never reaches the screen.
    fn reuse_key(&self) -> String {
        match self {
            Self::Loading => "\u{0}loading".to_string(),
            Self::Missing => "\u{0}missing".to_string(),
            Self::Ready { body, .. } => format!("\u{0}ready\n{body}"),
        }
    }

    /// The folder an embedded note's relative image paths resolve against:
    /// the embedded note's own, since that is where its author wrote them,
    /// not the folder of the note embedding it.
    fn image_base_directory(&self, embedding_directory: Option<&Path>) -> Option<PathBuf> {
        match self {
            Self::Ready { absolute, .. } => absolute.parent().map(Path::to_path_buf),
            Self::Loading | Self::Missing => embedding_directory.map(Path::to_path_buf),
        }
    }
}

/// Reads an embed's state, starting the load if this is the first time it has
/// been asked for. The editor is recomputed when the load lands, which is what
/// gets the loaded body onto the screen.
fn embed_state(
    key: EmbedKey,
    project: Option<Entity<Project>>,
    editor: WeakEntity<Editor>,
    cx: &mut App,
) -> EmbedState {
    if let Some(entry) = cx.default_global::<EmbedCache>().entries.get(&key) {
        return match entry {
            EmbedEntry::Pending => EmbedState::Loading,
            EmbedEntry::Missing => EmbedState::Missing,
            EmbedEntry::Ready {
                body,
                path,
                absolute,
            } => EmbedState::Ready {
                body: body.clone(),
                path: path.clone(),
                absolute: absolute.clone(),
            },
        };
    }
    // Without a project there is no vault to resolve a note name against.
    let Some(project) = project else {
        return EmbedState::Missing;
    };

    let resolved = resolve_embed_target(&project, key.source_directory.as_deref(), &key.target, cx);
    let Some((path, absolute)) = resolved else {
        cx.default_global::<EmbedCache>()
            .entries
            .insert(key, EmbedEntry::Missing);
        return EmbedState::Missing;
    };

    cx.global_mut::<EmbedCache>()
        .entries
        .insert(key.clone(), EmbedEntry::Pending);
    let fs = project.read(cx).fs().clone();
    cx.spawn(async move |cx| {
        let loaded = cx
            .background_spawn({
                let absolute = absolute.clone();
                async move { fs.load(&absolute).await }
            })
            .await;
        cx.update(|cx| {
            let entry = match loaded {
                Ok(text) => {
                    let body = match &key.section {
                        Some(section) => embed_section(&text, section),
                        None => Some(text),
                    };
                    match body {
                        Some(body) => EmbedEntry::Ready {
                            body: SharedString::from(body),
                            path,
                            absolute,
                        },
                        // The note exists but has no such heading.
                        None => EmbedEntry::Missing,
                    }
                }
                Err(_) => EmbedEntry::Missing,
            };
            cx.global_mut::<EmbedCache>().entries.insert(key, entry);
        });
        editor
            .update(cx, |editor, cx| recompute(editor, cx))
            .log_err();
    })
    .detach();

    EmbedState::Loading
}

/// Resolves a wikilink target to a note, the way Obsidian does: a target that
/// spells out a path is matched against the whole relative path first, and a
/// bare name is matched by file stem, preferring a note beside the embedding
/// one and then the shallowest match. The `.md` extension is implied.
fn resolve_embed_target(
    project: &Entity<Project>,
    source_directory: Option<&Path>,
    target: &str,
    cx: &App,
) -> Option<(ProjectPath, PathBuf)> {
    let target = WikilinkTarget::new(target)?;

    let mut best: Option<(u32, usize, ProjectPath, PathBuf)> = None;
    for worktree in project.read(cx).worktrees(cx) {
        let worktree_id = worktree.read(cx).id();
        let worktree = worktree.read(cx);
        for entry in worktree.entries(false, 0) {
            if !entry.is_file() || !entry.path.extension().is_some_and(is_note_extension) {
                continue;
            }
            let Some(rank) = target.rank(entry.path.as_unix_str(), entry.path.file_stem(), || {
                source_directory.is_some_and(|directory| {
                    worktree.absolutize(&entry.path).parent() == Some(directory)
                })
            }) else {
                continue;
            };
            let depth = entry.path.components().count();
            let better = best.as_ref().is_none_or(|(best_rank, best_depth, ..)| {
                (rank, depth) < (*best_rank, *best_depth)
            });
            if better {
                let absolute = worktree.absolutize(&entry.path);
                let path = ProjectPath {
                    worktree_id,
                    path: entry.path.clone(),
                };
                best = Some((rank, depth, path, absolute));
            }
        }
    }
    best.map(|(_, _, path, absolute)| (path, absolute))
}

/// A wikilink's note name, prepared for matching against the project's
/// notes. The note graph resolves links through this too, so the note a
/// link opens and the note the graph draws it to are always the same one.
pub struct WikilinkTarget {
    path: String,
    stem: String,
}

impl WikilinkTarget {
    /// `target` is what precedes any `#heading` or `|alias`.
    pub fn new(target: &str) -> Option<Self> {
        let target = target.trim().trim_end_matches(".md");
        if target.is_empty() {
            return None;
        }
        Some(Self {
            path: target.to_lowercase(),
            stem: Path::new(target).file_stem()?.to_str()?.to_lowercase(),
        })
    }

    /// The lowercase path a note must have, without `.md`, to match in full.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The lowercase file stem a note must have to match by name.
    pub fn stem(&self) -> &str {
        &self.stem
    }

    /// How well the note at `relative_path` (a note's path in its
    /// worktree, with `/` separators) answers to this target; lower is
    /// better and `None` is no match. Among equal ranks the note fewest
    /// folders deep wins, then the first one found.
    pub fn rank(
        &self,
        relative_path: &str,
        stem: Option<&str>,
        beside: impl FnOnce() -> bool,
    ) -> Option<u32> {
        if relative_path.to_lowercase().trim_end_matches(".md") == self.path {
            Some(0)
        } else if stem.map(str::to_lowercase).as_deref() == Some(self.stem.as_str()) {
            Some(if beside() { 1 } else { 2 })
        } else {
            None
        }
    }
}

/// A lowercase heading title as a GitHub-style anchor slug: punctuation
/// dropped, whitespace and hyphens collapsed to single hyphens.
fn heading_slug(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut pending_hyphen = false;
    for character in title.chars() {
        if character.is_alphanumeric() || character == '_' {
            if pending_hyphen && !slug.is_empty() {
                slug.push('-');
            }
            pending_hyphen = false;
            slug.push(character);
        } else if character.is_whitespace() || character == '-' {
            pending_hyphen = true;
        }
    }
    slug
}

/// An ATX heading's level and trimmed title, or `None` for any other line.
fn heading_title(line: &str) -> Option<(usize, &str)> {
    let hashes = line
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    line.get(hashes..)
        .map(str::trim)
        .map(|title| (hashes, title))
}

/// The slice of a note under one heading: from that heading to the next one at
/// the same or a higher level. Returns `None` when the note has no such
/// heading, which the card reports rather than silently embedding everything.
fn embed_section(text: &str, section: &str) -> Option<String> {
    let wanted = section.trim().to_lowercase();

    let mut lines = text.lines().enumerate();
    let (start, level) = lines.find_map(|(index, line)| {
        let (level, title) = heading_title(line)?;
        (title.to_lowercase() == wanted).then_some((index, level))
    })?;

    let end = text
        .lines()
        .enumerate()
        .skip(start + 1)
        .find(|(_, line)| heading_title(line).is_some_and(|(found, _)| found <= level))
        .map_or(text.lines().count(), |(index, _)| index);
    Some(
        text.lines()
            .take(end)
            .skip(start)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct MathKey {
    source: SharedString,
    style: MathStyle,
}

enum MathEntry {
    /// A background render is in flight; callers show the LaTeX source.
    Pending,
    Ready {
        /// The formula as an SVG document, handed to `svg()` so that gpui
        /// rasterizes it at the size it is actually drawn.
        svg: Arc<[u8]>,
        /// Fraction of the formula's height that sits below the text baseline.
        baseline_fraction: f32,
        /// Width of the formula in ems, used to size the element so it takes
        /// exactly the space the glyphs occupy.
        width_em: f32,
        height_em: f32,
    },
    /// The formula does not parse. Callers keep showing the source, which is
    /// also what the user needs to see in order to fix it, marked with the
    /// renderer's message.
    Failed { message: SharedString },
}

/// Rasterized formulas, keyed by content.
///
/// This is a global rather than per-editor state because rendering depends
/// only on [`MathKey`], and because the placeholder closure that reads it
/// receives just an `&mut App`.
#[derive(Default)]
struct MathCache {
    entries: HashMap<MathKey, MathEntry>,
}

impl gpui::Global for MathCache {}

/// Em size, in SVG user units, the formula's outlines are laid out in.
///
/// It sets only the coordinate scale of the vector document — `svg()` hands
/// the outlines to gpui, which rasterizes them at whatever size the element is
/// drawn — so any value works. It stays well above 1 so the emitted path
/// coordinates keep their precision.
const MATH_LAYOUT_EM: f32 = 64.0;

/// Formulas render at this multiple of the buffer font size. The KaTeX fonts
/// have a visibly smaller x-height than code fonts, so at 1:1 math looks
/// shrunken next to prose; this is the same ratio KaTeX's own stylesheet
/// applies (`.katex { font-size: 1.21em }`).
const MATH_FONT_SCALE: f32 = 1.21;

/// Ensures a render for `key` is in flight or complete, and returns whether
/// the cache already holds a finished image.
///
/// Called from `apply_decorations` rather than from the placeholder closure:
/// kicking off work during render would spawn a task on every frame.
fn request_math_render(key: MathKey, cx: &mut App) {
    // Read without `default_global`, which notifies `MathCache` observers on
    // every call: a cache hit must not wake every editor's math line styles.
    if cx
        .try_global::<MathCache>()
        .is_some_and(|cache| cache.entries.contains_key(&key))
    {
        return;
    }
    cx.default_global::<MathCache>()
        .entries
        .insert(key.clone(), MathEntry::Pending);

    // `svg()` paints through an alpha mask and takes its color from the
    // element's style, so the fill baked into the document never shows. That
    // is why `MathKey` carries no color: one render serves every theme.
    let theme = MathTheme {
        text_color: gpui::black(),
        font_size: MATH_LAYOUT_EM,
    };
    cx.spawn(async move |cx| {
        let rendered = cx
            .background_spawn({
                let key = key.clone();
                async move { math_render::render_to_svg(&key.source, key.style, &theme) }
            })
            .await;

        cx.update(|cx| {
            let entry = match rendered {
                Ok(rendered) => MathEntry::Ready {
                    baseline_fraction: rendered.baseline_fraction(),
                    width_em: rendered.width_em,
                    height_em: rendered.height_em + rendered.depth_em,
                    svg: Arc::from(rendered.svg.into_bytes()),
                },
                // The context layer only says which stage failed; the parser's
                // own message is the part that tells the user what to fix.
                Err(error) => MathEntry::Failed {
                    message: error.root_cause().to_string().into(),
                },
            };
            cx.global_mut::<MathCache>().entries.insert(key, entry);
            // The placeholder closures read the cache during render, so every
            // open editor needs a repaint to pick the new image up.
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Builds an inline placeholder at the font size of the editor painting it.
/// The minimap shares the main editor's display map, and so its
/// placeholders; a size read from settings draws minimap rows at full buffer
/// size, overlapping each other. Both editors push their own size as the
/// inherited text style while laying out and painting lines.
fn at_editor_font_size(
    render: impl 'static + FnOnce(Pixels, &mut App) -> AnyElement,
) -> AtEditorFontSize {
    AtEditorFontSize {
        render: Some(Box::new(render)),
    }
}

struct AtEditorFontSize {
    render: Option<Box<dyn FnOnce(Pixels, &mut App) -> AnyElement>>,
}

impl gpui::Element for AtEditorFontSize {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let mut child = match self.render.take() {
            Some(render) => render(font_size, cx),
            None => Empty.into_any_element(),
        };
        let layout_id = child.request_layout(window, cx);
        (layout_id, Some(child))
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child {
            child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child {
            child.paint(window, cx);
        }
    }
}

/// The LaTeX source shown in place of a formula that is still rendering or
/// that failed to. A failure gets the editor's diagnostic styling and the
/// renderer's message on hover; left as plain text, it reads as a formula
/// that silently did not render, with no hint about why.
fn math_source_fallback(
    id: impl Into<ElementId>,
    source: SharedString,
    entry: Option<&MathEntry>,
    font_size: Pixels,
    cx: &App,
) -> AnyElement {
    let text = div()
        .font(note_font(cx))
        .text_size(font_size)
        .text_color(cx.theme().colors().editor_foreground)
        .child(source);
    match entry {
        Some(MathEntry::Failed { message }) => text
            .id(id)
            .text_decoration_1()
            .text_decoration_wavy()
            .text_decoration_color(cx.theme().status().error)
            .tooltip(ui::Tooltip::text(format!("Math error: {message}")))
            .into_any_element(),
        _ => text.into_any_element(),
    }
}

/// Chunks carry their character positions in a `u128` bitmap, so the tab map
/// assumes no chunk exceeds 128 bytes. A placeholder is emitted as a single
/// chunk, so a label longer than that must be cut down (at a character
/// boundary) before it becomes display text; the rendered element still
/// shows the full label, and the measured width replaces this text's width
/// after the first layout.
fn placeholder_display_text(label: &SharedString) -> SharedString {
    const MAX_CHUNK_BYTES: usize = 128;
    if label.len() <= MAX_CHUNK_BYTES {
        label.clone()
    } else {
        label[..label.floor_char_boundary(MAX_CHUNK_BYTES)]
            .to_string()
            .into()
    }
}

/// Geometry of a rendered inline formula, shared by the placeholder that draws
/// it and by the line style that makes its row tall enough to hold it.
struct InlineMathLayout {
    width: Pixels,
    height: Pixels,
    pad_top: Pixels,
    pad_bottom: Pixels,
}

impl InlineMathLayout {
    fn new(
        baseline_fraction: f32,
        width_em: f32,
        height_em: f32,
        font_size: Pixels,
        cx: &App,
    ) -> Self {
        let theme_settings = theme_settings::ThemeSettings::get_global(cx);
        let line_height = font_size * theme_settings.line_height();
        let text_system = cx.text_system();
        let font_id = text_system.resolve_font(&note_font(cx));
        let ascent = text_system.ascent(font_id, font_size);
        // `TextSystem::descent` is negative on macOS (a signed offset below
        // the baseline), while the painted baseline's formula
        // (`gpui::paint_line`) works in magnitudes — feeding the signed value
        // into `baseline_offset` lands 2×descent too low, so compute the
        // baseline from magnitudes directly.
        let descent = text_system.descent(font_id, font_size).abs();
        let text_baseline = (line_height - ascent - descent) / 2.0 + ascent;

        let math_em = font_size * MATH_FONT_SCALE;
        let height = math_em * height_em;
        let width = math_em * width_em;
        // The editor centers inline elements in the line (element top lands at
        // `(line_height - height) / 2`), while text baselines sit at
        // `baseline_offset`. Shift the image by the difference so the
        // formula's baseline lands exactly on the text's. Text is centered in
        // the line too, so the shift does not depend on the line's height and
        // stays right on a row grown by `apply_math_line_styles`.
        let formula_ascent = height * (1.0 - baseline_fraction);
        let shift = text_baseline - (line_height - height) / 2.0 - formula_ascent;
        // The centering offsets a padded element by half its padding, so
        // doubling the needed shift as one-sided padding moves the image by
        // exactly `shift` without relying on inset positioning.
        let (pad_top, pad_bottom) = if shift >= gpui::px(0.) {
            (shift * 2.0, gpui::px(0.))
        } else {
            (gpui::px(0.), shift * -2.0)
        };
        Self {
            width,
            height,
            pad_top,
            pad_bottom,
        }
    }

    fn element_height(&self) -> Pixels {
        self.height + self.pad_top + self.pad_bottom
    }
}

fn fold_placeholder(marker: &InlineMarker, editor: WeakEntity<Editor>) -> FoldPlaceholder {
    // Pure hides collapse to zero-width text; bullets and checkboxes keep the
    // default placeholder text, whose visual is replaced by the rendered
    // element at its measured width.
    let collapsed_text = match &marker.kind {
        InlineKind::Hide { .. } => Some(SharedString::new_static("")),
        // The label stands in for the link in the display text, so soft
        // wrapping and the cursor's column math see the width that is drawn.
        InlineKind::Link { label, .. } => Some(placeholder_display_text(label)),
        InlineKind::Citation { rendered } => Some(placeholder_display_text(rendered)),
        InlineKind::Bullet
        | InlineKind::Checkbox { .. }
        | InlineKind::Footnote { .. }
        | InlineKind::Math { .. } => None,
    };
    let render: Arc<dyn Send + Sync + Fn(_, _, &mut App) -> gpui::AnyElement> = match &marker.kind {
        InlineKind::Hide { .. } => Arc::new(|_, _, _| Empty.into_any_element()),
        InlineKind::Bullet => Arc::new(|_, _, _| {
            at_editor_font_size(|font_size, cx| {
                div()
                    .font(note_font(cx))
                    .text_size(font_size)
                    .text_color(cx.theme().colors().text)
                    .child("•")
                    .into_any_element()
            })
            .into_any_element()
        }),
        InlineKind::Checkbox {
            checked,
            marker_range,
        } => {
            let checked = *checked;
            let marker_range = marker_range.clone();
            Arc::new(move |fold_id, _, _| {
                let editor = editor.clone();
                let marker_range = marker_range.clone();
                // Toggling is the checkbox's job, so it claims the press
                // instead of letting the editor place the cursor on the
                // marker: that would reveal the source, drop this element,
                // and lose the click before it could fire.
                div()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .child(
                        Checkbox::new(
                            fold_id,
                            if checked {
                                ToggleState::Selected
                            } else {
                                ToggleState::Unselected
                            },
                        )
                        .on_click(move |_, _, cx| {
                            toggle_task_marker(&editor, &marker_range, checked, cx);
                        }),
                    )
                    .into_any_element()
            })
        }
        InlineKind::Link { destination, label } => {
            let destination = destination.clone();
            let label = label.clone();
            Arc::new(move |fold_id, _, _| {
                let editor = editor.clone();
                let destination = destination.clone();
                let label = label.clone();
                at_editor_font_size(move |font_size, cx| {
                    div()
                        .id(fold_id)
                        .cursor_pointer()
                        .font(note_font(cx))
                        .text_size(font_size)
                        .text_color(cx.theme().colors().text_accent)
                        .hover(|style| style.underline())
                        .child(label)
                        // Opening the note is the link's job, so it claims the
                        // press instead of letting the editor place the cursor
                        // (which would reveal the source under the pointer).
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_click(move |_, window, cx| {
                            open_link(&editor, &destination, window, cx);
                        })
                        .into_any_element()
                })
                .into_any_element()
            })
        }
        InlineKind::Citation { rendered } => {
            let rendered = rendered.clone();
            Arc::new(move |_, _, _| {
                let rendered = rendered.clone();
                at_editor_font_size(move |font_size, cx| {
                    let colors = cx.theme().colors();
                    // The same chip the key carries in source, so a rendered
                    // citation and a revealed one read as the same object.
                    div()
                        .font(note_font(cx))
                        .text_size(font_size)
                        .text_color(colors.text)
                        .bg(colors.editor_document_highlight_read_background)
                        .rounded_sm()
                        .child(rendered)
                        .into_any_element()
                })
                .into_any_element()
            })
        }
        InlineKind::Footnote { label } => {
            let label = label.clone();
            Arc::new(move |_, _, _| {
                let label = label.clone();
                at_editor_font_size(move |font_size, cx| {
                    // The editor centers an inline element in the line, so the
                    // only way to raise a marker above the baseline is to pad it
                    // asymmetrically: bottom padding of 2d shifts it up by d.
                    let raise = font_size * 0.3;
                    div()
                        .pb(raise * 2.0)
                        .font(note_font(cx))
                        .text_size(font_size * 0.75)
                        .text_color(cx.theme().colors().text_accent)
                        .child(label)
                        .into_any_element()
                })
                .into_any_element()
            })
        }
        InlineKind::Math { source, style } => {
            let source = source.clone();
            let style = *style;
            Arc::new(move |fold_id, _, _| {
                let source = source.clone();
                at_editor_font_size(move |font_size, cx| {
                    let text_color = cx.theme().colors().editor_foreground;
                    let key = MathKey {
                        source: source.clone(),
                        style,
                    };
                    match cx
                        .try_global::<MathCache>()
                        .and_then(|cache| cache.entries.get(&key))
                    {
                        Some(MathEntry::Ready {
                            svg: document,
                            baseline_fraction,
                            width_em,
                            height_em,
                        }) => {
                            let layout = InlineMathLayout::new(
                                *baseline_fraction,
                                *width_em,
                                *height_em,
                                font_size,
                                cx,
                            );
                            div()
                                .h(layout.element_height())
                                .w(layout.width)
                                .pt(layout.pad_top)
                                .pb(layout.pad_bottom)
                                .child(
                                    svg()
                                        .data(document)
                                        .text_color(text_color)
                                        .h(layout.height)
                                        .w(layout.width),
                                )
                                .into_any_element()
                        }
                        // While a render is in flight — and permanently for a
                        // formula that does not parse — fall back to the LaTeX
                        // source, so the text never disappears out from under
                        // the user.
                        entry => math_source_fallback(fold_id, source, entry, font_size, cx),
                    }
                })
                .into_any_element()
            })
        }
    };
    FoldPlaceholder {
        render,
        constrain_width: false,
        merge_adjacent: false,
        type_tag: Some(TypeId::of::<LivePreviewFoldTag>()),
        collapsed_text,
    }
}

/// Distinct from every [`marker_content_key`], which are small integers or
/// hashes of a label.
const SOFT_BREAK_CONTENT_KEY: u64 = u64::MAX;

/// The single space a joined line break is drawn as.
fn soft_break_placeholder() -> FoldPlaceholder {
    FoldPlaceholder {
        render: Arc::new(|_, _, _| {
            at_editor_font_size(|font_size, cx| {
                div()
                    .font(note_font(cx))
                    .text_size(font_size)
                    .child(" ")
                    .into_any_element()
            })
            .into_any_element()
        }),
        constrain_width: false,
        merge_adjacent: false,
        type_tag: Some(TypeId::of::<LivePreviewFoldTag>()),
        collapsed_text: Some(SharedString::new_static(" ")),
    }
}

fn marker_content_key(kind: &InlineKind) -> u64 {
    match kind {
        InlineKind::Hide { .. } => 0,
        InlineKind::Bullet => 1,
        InlineKind::Checkbox { checked, .. } => 2 + u64::from(*checked),
        // The label is what the placeholder draws, so a `[^1]` edited into
        // `[^2]` over an unchanged range must not reuse the old concealment.
        InlineKind::Footnote { label } => {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = collections::FxHasher::default();
            label.hash(&mut hasher);
            4 + hasher.finish()
        }
        // A style change re-renders every group over unchanged ranges.
        InlineKind::Citation { rendered } => {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = collections::FxHasher::default();
            rendered.hash(&mut hasher);
            6 + hasher.finish()
        }
        // Both take part: the label is what is drawn, the destination is
        // what a click opens, and either can change over an unchanged range.
        InlineKind::Link { destination, label } => {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = collections::FxHasher::default();
            destination.hash(&mut hasher);
            label.hash(&mut hasher);
            4 + hasher.finish()
        }
        // Editing a formula changes what its placeholder must draw even though
        // its range is unchanged, so the source has to take part in the key or
        // the concealment is reused with a stale image.
        InlineKind::Math { source, style } => {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = collections::FxHasher::default();
            source.hash(&mut hasher);
            style.hash(&mut hasher);
            // Keep clear of the discriminants above. Footnotes hash into the
            // same space; the differing seed text makes a collision no more
            // likely than between two formulas.
            4 + hasher.finish()
        }
    }
}

fn toggle_task_marker(
    editor: &WeakEntity<Editor>,
    marker_range: &Range<Anchor>,
    currently_checked: bool,
    cx: &mut App,
) {
    editor
        .update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let range =
                marker_range.start.to_offset(&snapshot)..marker_range.end.to_offset(&snapshot);
            let existing: String = snapshot.text_for_range(range.clone()).collect();
            let expected = if currently_checked { "[x]" } else { "[ ]" };
            if existing.eq_ignore_ascii_case(expected) {
                let replacement = if currently_checked { "[ ]" } else { "[x]" };
                editor.edit([(range, replacement)], cx);
            }
        })
        .log_err();
}

fn buffer_base_directory(editor: &Editor, cx: &App) -> Option<PathBuf> {
    let buffer = editor.buffer().read(cx).as_singleton()?;
    let file = buffer.read(cx).file()?;
    let local = file.as_local()?;
    let mut path = local.abs_path(cx);
    path.pop();
    Some(path)
}

/// Click-to-reveal for a block widget: puts the cursor at the block's first
/// offset, which makes `recompute` drop the widget and show the raw markdown.
///
/// Clicks that a child button already claimed are skipped. `ButtonLike` calls
/// `window.prevent_default()` on left mouse down for exactly this reason, and
/// the editor's own `mouse_left_down` honors it — without the same check here,
/// pressing a rendered code block's copy button tore the widget down before
/// the mouse up could complete the click, so it revealed source instead of
/// copying.
fn reveal_source_on_mouse_down(
    editor: WeakEntity<Editor>,
    start: Anchor,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        if window.default_prevented() {
            return;
        }
        editor
            .update(cx, |editor, cx| {
                let snapshot = editor.buffer().read(cx).snapshot(cx);
                let offset = start.to_offset(&snapshot);
                editor.change_selections(Default::default(), window, cx, |selections| {
                    selections.select_ranges([offset..offset]);
                });
            })
            .log_err();
    }
}

fn render_markdown_block(
    markdown: Entity<Markdown>,
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    base_directory: Option<PathBuf>,
    indent_columns: u32,
    image_cache: Entity<RetainAllImageCache>,
    diagram: Option<SharedString>,
) -> RenderBlock {
    Arc::new(move |block_cx| {
        let mut style = block_markdown_style(block_cx.window, block_cx.app);
        let diagram_button = diagram.clone().map(|diagram| {
            let editor = editor.clone();
            let start = range.start;
            // Below the vendor renderer's copy button, which sits in the code
            // block's top-right corner beside its zoom readout.
            div()
                .absolute()
                .top(gpui::px(36.))
                .right_1()
                .debug_selector(|| "mdlp-open-diagram".into())
                // The block reveals its source on mouse down; a click on the
                // button must not tear the block down first.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    IconButton::new("mdlp-open-diagram", IconName::Maximize)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted)
                        .style(ButtonStyle::Filled)
                        .visible_on_hover("mdlp-diagram")
                        .tooltip(ui::Tooltip::text("Open Diagram in New Tab"))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let Some(line) = editor
                                .read_with(cx, |editor, cx| {
                                    let snapshot = editor.buffer().read(cx).snapshot(cx);
                                    start.to_point(&snapshot).row + 1
                                })
                                .log_err()
                            else {
                                return;
                            };
                            diagram_tab::open_diagram_in_tab(
                                &editor,
                                diagram.clone(),
                                line,
                                window,
                                cx,
                            );
                        }),
                )
        });
        let editor = editor.clone();
        let start = range.start;
        let range = range.clone();
        let base_directory = base_directory.clone();
        let image_cache = image_cache.clone();
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        // The scroll range can exceed the pane width because of other source
        // lines. Rendered prose must wrap inside the visible editor instead.
        let visible_width = editor
            .upgrade()
            .and_then(|entity| {
                entity
                    .read(block_cx.app)
                    .last_bounds()
                    .map(|bounds| bounds.size.width)
            })
            .unwrap_or(block_cx.max_width);
        let max_width = block_cx
            .max_width
            .min((visible_width - block_cx.margins.right).max(gpui::px(1.)));
        let source_click_editor = editor.clone();
        let is_quote = markdown
            .read(block_cx.app)
            .source()
            .trim_start()
            .starts_with('>');
        if is_quote {
            // Match the editor's rounded line height without forcing paragraph
            // gaps onto whole rows.
            style.base_text_style.line_height = block_cx.line_height.into();
            style.container_style.text.line_height = Some(block_cx.line_height.into());
            style.paragraph_line_height = block_cx.line_height.into();
            if let Some(spacing) =
                MarkdownLivePreviewSettings::get_global(block_cx.app).block_quote_paragraph_spacing
            {
                style.paragraph_spacing = gpui::px(spacing);
            }
        }
        div()
            .debug_selector(|| "mdlp-prose-block".into())
            // The editor rounds block heights up to whole rows. Share that
            // unused space above and below a quote instead of leaving it below.
            .when(is_quote, |block| {
                block.flex().flex_col().justify_center().h_full()
            })
            .pl(gutter_width)
            .w(max_width)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                reveal_source_on_mouse_down(editor, start),
            )
            .child(
                MarkdownElement::new(markdown.clone(), style)
                    .image_resolver(move |destination, _cx| {
                        resolve_image_source(destination, base_directory.as_deref(), &image_cache)
                    })
                    // A click on the widget's own text never reaches the
                    // wrapper's mouse-down handler: `MarkdownElement` claims
                    // it for text selection and prevents default, which the
                    // wrapper honors (it must, for code block copy buttons).
                    // Claiming the click here instead reveals the source with
                    // the cursor at the clicked character, Obsidian-style.
                    .on_source_click(move |source_index, _click_count, window, cx| {
                        // A prevented default at this point is a button
                        // consuming the click (e.g. a code block's copy
                        // button); revealing would tear the button down
                        // before its mouse-up completes the click.
                        if window.default_prevented() {
                            return false;
                        }
                        reveal_at_source_index(
                            &source_click_editor,
                            &range,
                            source_index,
                            indent_columns,
                            window,
                            cx,
                        )
                    }),
            )
            .when_some(diagram_button, |block, button| {
                block.relative().group("mdlp-diagram").child(button)
            })
            .into_any_element()
    })
}

/// Bytes of leading whitespace that move `line` `columns` columns left,
/// stopping early at its first non-blank character.
fn indent_bytes(line: &str, columns: u32) -> usize {
    let mut width = 0;
    let mut bytes = 0;
    for character in line.chars() {
        if width >= columns {
            break;
        }
        match character {
            ' ' => width += 1,
            '\t' => width += 4,
            _ => break,
        }
        bytes += character.len_utf8();
    }
    bytes
}

fn dedent_block_source(source: &str, columns: u32) -> String {
    if columns == 0 {
        return source.to_string();
    }
    source
        .split_inclusive('\n')
        .map(|line| &line[indent_bytes(line, columns)..])
        .collect()
}

/// Maps an index into `dedent_block_source(original, columns)` back to the
/// same character in `original`.
fn index_before_dedent(original: &str, columns: u32, dedented_index: usize) -> usize {
    let mut original_offset = 0;
    let mut dedented_offset = 0;
    for line in original.split_inclusive('\n') {
        let stripped = indent_bytes(line, columns);
        let kept = line.len() - stripped;
        if dedented_index < dedented_offset + kept {
            return original_offset + stripped + (dedented_index - dedented_offset);
        }
        original_offset += line.len();
        dedented_offset += kept;
    }
    original_offset + (dedented_index - dedented_offset)
}

/// Reveals a widget's source with the cursor at `source_index`, an index into
/// the markdown string the widget renders, which starts at the block's start
/// offset, with up to `indent_columns` of each line's indentation removed.
/// Returns false when the editor is gone so the widget can fall back to its
/// own text selection.
fn reveal_at_source_index(
    editor: &WeakEntity<Editor>,
    range: &Range<Anchor>,
    source_index: usize,
    indent_columns: u32,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    editor
        .update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let start = range.start.to_offset(&snapshot).0;
            let end = range.end.to_offset(&snapshot).0;
            let source_index = if indent_columns == 0 {
                source_index
            } else {
                let original: String = snapshot
                    .text_for_range(MultiBufferOffset(start)..MultiBufferOffset(end))
                    .collect();
                index_before_dedent(&original, indent_columns, source_index)
            };
            // The widget's mini-document can carry appended reference
            // definitions past the block's own text; clamp to the block.
            let offset = snapshot.clip_offset(
                MultiBufferOffset((start + source_index).min(end)),
                text::Bias::Left,
            );
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([offset..offset]);
            });
        })
        .is_ok()
}

fn atx_heading_marker_offsets(source: &str, level: u8) -> (usize, usize) {
    let trimmed = source.trim_start_matches([' ', '\t']);
    let indent = source.len().saturating_sub(trimmed.len());
    let marker_end = (indent + level as usize).min(source.len());
    let after_marker = source.get(marker_end..).unwrap_or("");
    let content = after_marker.trim_start_matches([' ', '\t']);
    let content_start = source.len().saturating_sub(content.len());
    (marker_end, content_start)
}
/// next run of exactly N backticks closes it. An unclosed run opens nothing.
fn code_span_ranges(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        let open_start = index;
        while index < bytes.len() && bytes[index] == b'`' {
            index += 1;
        }
        let run = index - open_start;
        let mut search = index;
        while let Some(next) = text[search..].find('`') {
            let close_start = search + next;
            let mut close_end = close_start;
            while close_end < bytes.len() && bytes[close_end] == b'`' {
                close_end += 1;
            }
            if close_end - close_start == run {
                spans.push(open_start..close_end);
                index = close_end;
                break;
            }
            search = close_end;
        }
    }
    spans
}

/// The destination scheme a wikilink in a block widget's markdown (a table
/// cell, a callout, an embed) is rewritten to, so the widget's link click can
/// tell it from a markdown link and open the note by name, as clicking a
/// wikilink in the body does.
const RENDERED_WIKILINK_SCHEME: &str = "suzuri-wikilink:";

/// The destination scheme a `#tag` in a callout is rewritten to. The markdown
/// crate knows no tags, but it lets a link choose its style by destination.
const RENDERED_TAG_SCHEME: &str = "suzuri-tag:";

/// Rewrites what a callout can hold and the markdown crate cannot read.
fn callout_markdown(text: &str) -> String {
    tag_link_text(&wikilink_link_text(text)).into_owned()
}

/// Rewrites each `#tag` to a link that `RENDERED_TAG_SCHEME` marks, by the
/// rules `scan_tags` applies to the rest of the note.
fn tag_link_text(text: &str) -> Cow<'_, str> {
    if !text.contains('#') {
        return Cow::Borrowed(text);
    }
    // Code is not prose, and a link cannot hold another link.
    let excluded: Vec<Range<usize>> = pulldown_cmark::Parser::new(text)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            use pulldown_cmark::{Event, Tag};
            matches!(
                event,
                Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_))
                    | Event::Code(_)
                    | Event::Html(_)
                    | Event::InlineHtml(_)
            )
            .then_some(range)
        })
        .collect();

    let mut out = String::new();
    let mut copied = 0;
    for (hash, _) in text.match_indices('#') {
        if excluded.iter().any(|range| range.contains(&hash)) {
            continue;
        }
        let Some(body) = tag_at(text, hash) else {
            continue;
        };
        out.push_str(&text[copied..hash]);
        // Unescaped, `#_draft_` would lose its underscores to emphasis.
        let label = body.replace('_', "\\_");
        out.push_str(&format!("[#{label}](<{RENDERED_TAG_SCHEME}{body}>)"));
        copied = hash + 1 + body.len();
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// Escapes a line that would open a block, such as `1. Goals` or `# Goals`,
/// so that it renders as the single line of text a callout title is.
fn inline_only_markdown(line: &str) -> Cow<'_, str> {
    let opens_paragraph = matches!(
        pulldown_cmark::Parser::new(line).next(),
        None | Some(pulldown_cmark::Event::Start(pulldown_cmark::Tag::Paragraph))
    );
    if opens_paragraph {
        return Cow::Borrowed(line);
    }
    // An ordered list's marker is the punctuation after its number.
    let marker = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    Cow::Owned(format!("{}\\{}", &line[..marker], &line[marker..]))
}

/// Wikilinks are concealed on the buffer text by `scan_wikilinks`, but a
/// table cell, callout body, or embed is rendered by the markdown crate,
/// which has no wikilink support, so the raw `[[..]]` would reach the screen.
/// Rewrite each to a markdown link labeled with the text concealment shows,
/// which the widget can open. A target or label that markdown link syntax
/// cannot carry falls back to the plain display text.
fn wikilink_link_text(text: &str) -> Cow<'_, str> {
    rewrite_wikilinks_as_links(text).0
}

/// `wikilink_link_text`, with where each wikilink went.
fn rewrite_wikilinks_as_links(text: &str) -> (Cow<'_, str>, Vec<WikilinkRewrite>) {
    replace_wikilinks(text, |inner, display| {
        let target = match inner.find('|') {
            // Inside a pipe table the alias pipe is escaped as `\|`.
            Some(pipe) => inner[..pipe].trim_end_matches('\\'),
            None => inner,
        }
        .trim();
        let carries = |text: &str, forbidden: &[char]| !text.contains(forbidden);
        if target.is_empty()
            || !carries(target, &['<', '>', '\\'])
            || !carries(display, &['[', ']'])
        {
            return display.to_string();
        }
        format!("[{display}](<{RENDERED_WIKILINK_SCHEME}{target}>)")
    })
}

/// Rewrites each `[[..]]` in `text` to `replacement(inner, display)`, where
/// `display` is what concealment shows for it. Embeds (`![[..]]`) and code
/// spans are left raw, matching `scan_wikilinks`.
fn replace_wikilinks(
    text: &str,
    replacement: impl Fn(&str, &str) -> String,
) -> (Cow<'_, str>, Vec<WikilinkRewrite>) {
    let mut rewrites = Vec::new();
    if !text.contains("[[") {
        return (Cow::Borrowed(text), rewrites);
    }
    let code_spans = code_span_ranges(text);
    let mut out = String::new();
    let mut copied = 0;
    let mut search_from = 0;
    while let Some(open_offset) = text[search_from..].find("[[") {
        let open = search_from + open_offset;
        let Some(close_offset) = text[open + 2..].find("]]") else {
            break;
        };
        let close = open + 2 + close_offset;
        search_from = close + 2;

        let inner = &text[open + 2..close];
        if inner.is_empty() || inner.contains('\n') || inner.contains("[[") {
            continue;
        }
        if text[..open].ends_with('!') {
            continue;
        }
        if code_spans
            .iter()
            .any(|span| span.start < close + 2 && open < span.end)
        {
            continue;
        }

        // `[[target|alias]]` shows the alias; everything else shows the inner
        // text verbatim, so `[[Note#heading]]` keeps its heading.
        let display = match inner.find('|') {
            Some(pipe) => &inner[pipe + 1..],
            None => inner,
        };
        out.push_str(&text[copied..open]);
        let rewritten_start = out.len();
        out.push_str(&replacement(inner, display));
        copied = close + 2;
        rewrites.push(WikilinkRewrite {
            source: open..copied,
            rewritten: rewritten_start..out.len(),
        });
    }
    if copied == 0 {
        return (Cow::Borrowed(text), rewrites);
    }
    out.push_str(&text[copied..]);
    (Cow::Owned(out), rewrites)
}

/// Where `replace_wikilinks` put one wikilink's replacement.
#[derive(Clone, Debug)]
struct WikilinkRewrite {
    source: Range<usize>,
    rewritten: Range<usize>,
}

/// Maps an offset in rewritten text back to the text the wikilinks came from.
/// An offset inside a replacement maps to the end of its wikilink.
fn offset_before_rewrites(rewrites: &[WikilinkRewrite], offset: usize) -> usize {
    match rewrites
        .iter()
        .rev()
        .find(|rewrite| rewrite.rewritten.start < offset)
    {
        Some(rewrite) => rewrite.source.end + offset.saturating_sub(rewrite.rewritten.end),
        None => offset,
    }
}

/// A table column's size in characters of the buffer font.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TableColumnMetrics {
    /// The width the column takes when the table fits the editor: its longest
    /// cell, capped so one long cell cannot claim the whole row.
    natural: f32,
    /// The narrowest the column can get without breaking a word: its longest
    /// run of characters with no line-break opportunity.
    minimum: f32,
    /// The uncapped length of its longest cell, which decides how much of the
    /// spare width the column gets when the table has to shrink.
    length: f32,
}

const MIN_TABLE_COLUMN_CHARACTERS: f32 = 3.;
const MAX_TABLE_COLUMN_CHARACTERS: f32 = 60.;

fn table_column_metrics(
    structure: &TableStructure,
    snapshot: &MultiBufferSnapshot,
) -> Vec<TableColumnMetrics> {
    let columns = structure.header.len().max(
        structure
            .rows
            .iter()
            .map(|row| row.len())
            .max()
            .unwrap_or(0),
    );
    let mut metrics = vec![
        TableColumnMetrics {
            natural: MIN_TABLE_COLUMN_CHARACTERS,
            minimum: MIN_TABLE_COLUMN_CHARACTERS,
            length: MIN_TABLE_COLUMN_CHARACTERS,
        };
        columns
    ];
    let mut measure = |cells: &[Range<Anchor>]| {
        for (index, range) in cells.iter().enumerate() {
            let start = range.start.to_offset(snapshot);
            let end = range.end.to_offset(snapshot);
            let text: String = snapshot.text_for_range(start..end).collect();
            let length = text.trim().chars().count() as f32;
            let longest_word = longest_unbreakable_run(&text) as f32;
            if let Some(column) = metrics.get_mut(index) {
                column.length = column.length.max(length);
                column.natural = column
                    .natural
                    .max(length.clamp(MIN_TABLE_COLUMN_CHARACTERS, MAX_TABLE_COLUMN_CHARACTERS));
                column.minimum = column.minimum.max(
                    longest_word.clamp(MIN_TABLE_COLUMN_CHARACTERS, MAX_TABLE_COLUMN_CHARACTERS),
                );
            }
        }
    };
    measure(&structure.header);
    for row in &structure.rows {
        measure(row);
    }
    metrics
}

/// The length in characters of the longest stretch of `text` that cannot wrap.
///
/// Uses the segmenter GPUI's line wrapper breaks lines with, so a column this
/// wide is the narrowest that wraps without splitting a word. Whitespace alone
/// would not do: text without spaces, such as Chinese, breaks between
/// characters, and would otherwise count as one word that pins its column.
fn longest_unbreakable_run(text: &str) -> usize {
    let mut longest = 0;
    let mut run_start = 0;
    for run_end in icu_segmenter::LineSegmenter::new_for_non_complex_scripts(Default::default())
        .segment_str(text)
    {
        if let Some(run) = text.get(run_start..run_end) {
            longest = longest.max(run.trim().chars().count());
        }
        run_start = run_end;
    }
    longest
}

/// Column widths for a table that has `available` width to lay out in.
///
/// A table that fits keeps every column at its natural width. One that does
/// not is shrunk the way a browser shrinks it: each column keeps its longest
/// word, and the width left over goes to the columns in proportion to how
/// much text they hold, so all of them wrap instead of only the ones over the
/// natural cap. Only when the longest words alone do not fit does the table
/// stay wider than `available`, for its container to scroll.
fn fit_table_column_widths(
    metrics: &[TableColumnMetrics],
    available: gpui::Pixels,
    column_width: impl Fn(f32) -> gpui::Pixels,
) -> Vec<gpui::Pixels> {
    let natural: Vec<gpui::Pixels> = metrics
        .iter()
        .map(|column| column_width(column.natural))
        .collect();
    let natural_total = natural
        .iter()
        .fold(gpui::px(0.), |total, width| total + *width);
    if natural_total <= available {
        return natural;
    }
    let mut widths: Vec<gpui::Pixels> = metrics
        .iter()
        .map(|column| column_width(column.minimum))
        .collect();
    let minimum_total = widths
        .iter()
        .fold(gpui::px(0.), |total, width| total + *width);
    if minimum_total >= available {
        return widths;
    }

    let mut spare = available - minimum_total;
    let mut growing: Vec<usize> = (0..metrics.len())
        .filter(|&index| natural[index] > widths[index])
        .collect();
    // A column never grows past its natural width, so one whose share would
    // take it there is settled at that width and the rest is shared again.
    while !growing.is_empty() {
        let share = |index: usize| (metrics[index].length - metrics[index].minimum).max(1.);
        let total_share: f32 = growing.iter().map(|&index| share(index)).sum();
        let settled: Vec<usize> = growing
            .iter()
            .copied()
            .filter(|&index| widths[index] + spare * (share(index) / total_share) >= natural[index])
            .collect();
        if settled.is_empty() {
            for &index in &growing {
                // Rounded down so the columns never add up to a fraction more
                // than `available`, which would leave the table scrollable.
                widths[index] = (widths[index] + spare * (share(index) / total_share)).floor();
            }
            break;
        }
        for &index in &settled {
            spare -= natural[index] - widths[index];
            widths[index] = natural[index];
        }
        growing.retain(|index| !settled.contains(index));
    }
    widths
}

/// Starts editing a table cell: mounts a focused editor over it, committing on
/// enter/tab/blur and cancelling on escape. The cursor starts at byte `cursor`
/// of the cell's trimmed source, or at its end.
fn start_cell_edit(
    weak_editor: WeakEntity<Editor>,
    cell_range: Range<Anchor>,
    cursor: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(main_editor) = weak_editor.upgrade() else {
        return;
    };
    // Commit any cell already being edited.
    main_editor.update(cx, |editor, cx| commit_active_cell(editor, cx));

    // Re-resolve the clicked cell from live text: the widget's captured
    // ranges go stale whenever an edit lands before the widget refreshes.
    let snapshot = main_editor.read(cx).buffer().read(cx).snapshot(cx);
    let stale_start = cell_range.start.to_offset(&snapshot);
    let Some((_, structure)) = parse_table_at(&snapshot, stale_start) else {
        return;
    };
    let all_cells = structure.cells_in_order();
    let Some((cell_index, cell_range)) = all_cells
        .iter()
        .enumerate()
        .find(|(_, candidate)| {
            let start = candidate.start.to_offset(&snapshot);
            let end = candidate.end.to_offset(&snapshot);
            start <= stale_start && stale_start <= end
        })
        .map(|(index, range)| (index, range.clone()))
    else {
        return;
    };
    // `cells_in_order` puts the header first, one cell per column.
    let alignment = structure
        .alignments
        .get(cell_index % structure.header.len().max(1))
        .copied()
        .unwrap_or(CellAlignment::None);
    let start = cell_range.start.to_offset(&snapshot);
    let end = cell_range.end.to_offset(&snapshot);
    let text: String = snapshot.text_for_range(start..end).collect();

    let cell_editor = cx.new(|cx| {
        let mut editor = Editor::auto_height_unbounded(1, window, cx);
        editor.set_soft_wrap();
        editor.set_offset_content(false, cx);
        editor.set_text_style_refinement(TextStyleRefinement {
            color: Some(cx.theme().colors().text),
            text_align: Some(alignment.text_align()),
            ..note_typography(cx)
        });
        editor.set_text(text.trim(), window, cx);
        if let Some(cursor) = cursor {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let cursor = snapshot.clip_offset(MultiBufferOffset(cursor), text::Bias::Left);
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([cursor..cursor])
            });
        }
        editor
    });

    let mut subscriptions = Vec::new();
    main_editor.update(cx, |_, cx| {
        subscriptions.push(cx.subscribe(
            &cell_editor,
            |editor, blurred, event: &EditorEvent, cx| {
                // Only commit if this editor is still the active cell: when
                // Tab moves editing to the next cell, the old editor's blur
                // must not commit (and clear) the new one.
                if matches!(event, EditorEvent::Blurred)
                    && editor
                        .addon::<LivePreviewAddon>()
                        .and_then(|addon| addon.active_cell.as_ref())
                        .is_some_and(|cell| cell.editor == blurred)
                {
                    commit_active_cell(editor, cx);
                }
            },
        ));
    });

    let next_cell = all_cells
        .iter()
        .position(|candidate| {
            candidate.start.to_offset(&snapshot) == start
                && candidate.end.to_offset(&snapshot) == end
        })
        .and_then(|index| all_cells.get(index + 1).cloned());

    cell_editor.update(cx, |editor, _| {
        let weak = weak_editor.clone();
        subscriptions.push(editor.register_action::<editor::actions::Newline>(
            move |_, window, cx| {
                weak.update(cx, |editor, cx| {
                    commit_active_cell(editor, cx);
                    refocus_main_editor(editor, window, cx);
                })
                .log_err();
            },
        ));
        let weak = weak_editor.clone();
        subscriptions.push(
            editor.register_action::<editor::actions::Tab>(move |_, window, cx| {
                let next = next_cell.clone();
                weak.update(cx, |editor, cx| {
                    commit_active_cell(editor, cx);
                })
                .log_err();
                match next {
                    Some(next) => start_cell_edit(weak.clone(), next, None, window, cx),
                    None => {
                        weak.update(cx, |editor, cx| refocus_main_editor(editor, window, cx))
                            .log_err();
                    }
                }
            }),
        );
        let weak = weak_editor.clone();
        subscriptions.push(editor.register_action::<editor::actions::Cancel>(
            move |_, window, cx| {
                weak.update(cx, |editor, cx| {
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        addon.active_cell = None;
                    }
                    refocus_main_editor(editor, window, cx);
                    cx.notify();
                })
                .log_err();
            },
        ));
    });

    let focus_handle = cell_editor.read(cx).focus_handle(cx);
    window.focus(&focus_handle, cx);

    main_editor.update(cx, |editor, cx| {
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.selected_table_unit = None;
            addon.selected_cells = None;
            addon.active_cell = Some(ActiveTableCell {
                cell_range,
                editor: cell_editor,
                _subscriptions: subscriptions,
            });
        }
        cx.notify();
    });
}

fn refocus_main_editor(editor: &Editor, window: &mut Window, cx: &mut Context<Editor>) {
    let focus_handle = editor.focus_handle(cx);
    window.focus(&focus_handle, cx);
}

/// Drags the cell selection's head to `position` once the pointer, pressed
/// in a cell of this table, has left that cell. The cell editor the press
/// opened is committed and focus returns to the main editor, where Copy, Cut
/// and Delete act on the selection.
fn extend_cell_selection(
    weak_editor: &WeakEntity<Editor>,
    table_range: &Range<Anchor>,
    position: TableCellPosition,
    window: &mut Window,
    cx: &mut App,
) {
    weak_editor
        .update(cx, |editor, cx| {
            let Some(addon) = editor.addon_mut::<LivePreviewAddon>() else {
                return;
            };
            let Some(anchor) = addon
                .cell_press
                .as_ref()
                .filter(|(press_table, _)| press_table.start == table_range.start)
                .map(|(_, anchor)| *anchor)
            else {
                return;
            };
            match &mut addon.selected_cells {
                Some(selection) if selection.anchor == anchor => {
                    if selection.head == position {
                        return;
                    }
                    selection.head = position;
                }
                _ => {
                    if anchor == position {
                        return;
                    }
                    addon.selected_table_unit = None;
                    addon.selected_cells = Some(TableCellSelection {
                        table_range: table_range.clone(),
                        anchor,
                        head: position,
                    });
                    commit_active_cell(editor, cx);
                    refocus_main_editor(editor, window, cx);
                }
            }
            cx.notify();
        })
        .log_err();
}

fn clear_cell_press(weak_editor: &WeakEntity<Editor>, cx: &mut App) {
    weak_editor
        .update(cx, |editor, _| {
            if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                addon.cell_press = None;
            }
        })
        .log_err();
}

/// Records the insertion boundary the pointer indicates, notifying only on
/// change.
fn set_drop_boundary(
    weak_editor: &WeakEntity<Editor>,
    table_range: &Range<Anchor>,
    boundary: TableBoundary,
    cx: &mut App,
) {
    weak_editor
        .update(cx, |editor, cx| {
            if let Some(addon) = editor.addon_mut::<LivePreviewAddon>()
                && addon.drop_boundary.as_ref().map(|(_, current)| *current) != Some(boundary)
            {
                addon.drop_boundary = Some((table_range.clone(), boundary));
                cx.notify();
            }
        })
        .log_err();
}

/// Marks the unit a handle drag just started from; the widget outlines it
/// in place while the drag is active.
fn record_drag_source(
    weak_editor: &WeakEntity<Editor>,
    table_range: &Range<Anchor>,
    unit: TableUnit,
    cx: &mut App,
) {
    weak_editor
        .update(cx, |editor, cx| {
            if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                addon.selected_table_unit = None;
                addon.drag_source = Some(TableUnitSelection {
                    table_range: table_range.clone(),
                    unit,
                });
                addon.drop_boundary = None;
            }
            cx.notify();
        })
        .log_err();
}

/// Deletes a single character in buffer space when the deletion borders a
/// rendered block widget, bypassing the editor's display-map-based deletion.
///
/// The editor's own backspace/delete compute their range with
/// `movement::left`/`right` on the display map, and those clip *through*
/// `BlockPlacement::Replace` rows: forward-deleting the empty line above a
/// rendered heading swallowed the heading's entire replaced range along with
/// the newline. Returns false when no rendered block borders the deletion,
/// so the caller can propagate to the editor's normal handling (which is
/// also what keeps indent-aware backspace and autoclose pairs working
/// everywhere else).
fn delete_adjacent_to_block(weak_editor: &WeakEntity<Editor>, forward: bool, cx: &mut App) -> bool {
    let Some(editor) = weak_editor.upgrade() else {
        return false;
    };
    editor.update(cx, |editor, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let decorated_ranges: Vec<Range<usize>> = editor
            .addon::<LivePreviewAddon>()
            .map(|addon| {
                let mut ranges = addon
                    .applied_blocks
                    .iter()
                    .map(|block| {
                        block.range.start.to_offset(&snapshot).0
                            ..block.range.end.to_offset(&snapshot).0
                    })
                    .collect::<Vec<_>>();
                if let Some(markers) = &addon.markers {
                    ranges.extend(markers.blocks.iter().filter_map(|marker| {
                        matches!(marker.kind, BlockRenderKind::Heading { .. }).then(|| {
                            marker.range.start.to_offset(&snapshot).0
                                ..marker.range.end.to_offset(&snapshot).0
                        })
                    }));
                }
                ranges
            })
            .unwrap_or_default();
        if decorated_ranges.is_empty() {
            return false;
        }
        let selections = selection_offset_ranges(editor, &snapshot);
        if selections.iter().any(|range| range.start != range.end) {
            return false;
        }
        let deletions: Vec<Range<usize>> = selections
            .iter()
            .map(|caret| {
                let head = caret.start;
                if forward {
                    head..snapshot
                        .clip_offset(MultiBufferOffset(head + 1), text::Bias::Right)
                        .0
                } else {
                    snapshot
                        .clip_offset(MultiBufferOffset(head.saturating_sub(1)), text::Bias::Left)
                        .0..head
                }
            })
            .filter(|deletion| deletion.start < deletion.end)
            .collect();
        let borders_decoration = deletions.iter().any(|deletion| {
            decorated_ranges
                .iter()
                .any(|range| deletion.start <= range.end && range.start <= deletion.end)
        });
        if !borders_decoration || deletions.is_empty() {
            return false;
        }
        editor.buffer().update(cx, |multibuffer, cx| {
            multibuffer.edit(
                deletions.into_iter().map(|deletion| {
                    (
                        MultiBufferOffset(deletion.start)..MultiBufferOffset(deletion.end),
                        "",
                    )
                }),
                None,
                cx,
            );
        });
        true
    })
}

/// Deletes a whole bracketed citation group when a single caret backspaces
/// at its end or forward-deletes at its start. A citation arrives as one
/// token through completion, so it should leave the same way; editing a key
/// letter by letter stays available by moving the cursor inside the group.
/// Returns false when no caret borders a group so the caller can propagate.
fn delete_adjacent_citation(weak_editor: &WeakEntity<Editor>, forward: bool, cx: &mut App) -> bool {
    let Some(editor) = weak_editor.upgrade() else {
        return false;
    };
    editor.update(cx, |editor, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let groups: Vec<Range<usize>> = editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.markers.as_ref())
            .map(|markers| {
                markers
                    .citation_groups
                    .iter()
                    .map(|range| {
                        range.start.to_offset(&snapshot).0..range.end.to_offset(&snapshot).0
                    })
                    .collect()
            })
            .unwrap_or_default();
        if groups.is_empty() {
            return false;
        }
        let selections = selection_offset_ranges(editor, &snapshot);
        let [caret] = selections.as_slice() else {
            return false;
        };
        if caret.start != caret.end {
            return false;
        }
        let head = caret.start;
        let Some(group) = groups.iter().find(|group| {
            if forward {
                group.start == head
            } else {
                group.end == head
            }
        }) else {
            return false;
        };
        let deletion = MultiBufferOffset(group.start)..MultiBufferOffset(group.end);
        editor.buffer().update(cx, |multibuffer, cx| {
            multibuffer.edit([(deletion, "")], None, cx);
        });
        true
    })
}

/// The selected cell rectangle with its table re-parsed from live text.
fn selected_cells_in_table(
    editor: &Editor,
    cx: &App,
) -> Option<(
    std::ops::RangeInclusive<usize>,
    std::ops::RangeInclusive<usize>,
    TableStructure,
)> {
    let selection = editor
        .addon::<LivePreviewAddon>()?
        .selected_cells
        .as_ref()?;
    let (_, structure) = fresh_table_at(editor, &selection.table_range, cx)?;
    Some((selection.grid_rows(), selection.columns(), structure))
}

/// Copies the dragged cell rectangle as tab-separated rows, which
/// spreadsheets paste as cells. Returns false when no cells are selected.
fn copy_selected_table_cells(weak_editor: &WeakEntity<Editor>, cx: &mut App) -> bool {
    let Some(editor) = weak_editor.upgrade() else {
        return false;
    };
    let Some(text) = editor.read_with(cx, |editor, cx| {
        let (grid_rows, columns, structure) = selected_cells_in_table(editor, cx)?;
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let text = grid_rows
            .map(|grid_row| {
                columns
                    .clone()
                    .map(|column| {
                        structure
                            .cell_at((grid_row, column))
                            .map(|range| table_cell_text(range, &snapshot))
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(text)
    }) else {
        return false;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    true
}

/// Empties every cell in the dragged rectangle, keeping the table's shape.
/// Returns false when no cells are selected.
fn clear_selected_table_cells(weak_editor: &WeakEntity<Editor>, cx: &mut App) -> bool {
    let Some(editor) = weak_editor.upgrade() else {
        return false;
    };
    editor.update(cx, |editor, cx| {
        let Some((grid_rows, columns, structure)) = selected_cells_in_table(editor, cx) else {
            return false;
        };
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let edits = grid_rows
            .flat_map(|grid_row| columns.clone().map(move |column| (grid_row, column)))
            .filter_map(|position| structure.cell_at(position))
            .filter(|range| !(range.start == Anchor::Min && range.end == Anchor::Min))
            .map(|range| {
                (
                    range.start.to_offset(&snapshot)..range.end.to_offset(&snapshot),
                    "  ",
                )
            })
            .collect::<Vec<_>>();
        editor.buffer().update(cx, |multibuffer, cx| {
            multibuffer.edit(edits, None, cx);
        });
        cx.notify();
        true
    })
}

/// Copies the row/column currently selected via its handle, tab-separated so
/// spreadsheets paste it as cells. Returns false when there is no selection
/// so the caller can propagate.
fn copy_selected_table_unit(weak_editor: &WeakEntity<Editor>, cx: &mut App) -> bool {
    let Some(editor) = weak_editor.upgrade() else {
        return false;
    };
    let Some(text) = editor.read_with(cx, |editor, cx| {
        let selection = editor
            .addon::<LivePreviewAddon>()?
            .selected_table_unit
            .as_ref()?;
        let (_, structure) = fresh_table_at(editor, &selection.table_range, cx)?;
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        Some(table_unit_text(&structure, selection.unit, &snapshot))
    }) else {
        return false;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    true
}

/// A cell's text as a reader sees it: trimmed, with GFM pipe escapes undone.
fn table_cell_text(range: &Range<Anchor>, snapshot: &MultiBufferSnapshot) -> String {
    let start = range.start.to_offset(snapshot);
    let end = range.end.to_offset(snapshot).max(start);
    snapshot
        .text_for_range(start..end)
        .collect::<String>()
        .trim()
        .replace("\\|", "|")
}

/// A row's cells joined by tabs, or a column's cells (header first) joined by
/// newlines.
fn table_unit_text(
    structure: &TableStructure,
    unit: TableUnit,
    snapshot: &MultiBufferSnapshot,
) -> String {
    let cell_text = |range: &Range<Anchor>| table_cell_text(range, snapshot);
    match unit {
        TableUnit::Row(row) => structure
            .rows
            .get(row)
            .map(|cells| cells.iter().map(cell_text).collect::<Vec<_>>().join("\t"))
            .unwrap_or_default(),
        TableUnit::Column(column) => std::iter::once(&structure.header)
            .chain(&structure.rows)
            .filter_map(|cells| cells.get(column))
            .map(cell_text)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Deletes the row/column currently selected via its handle, if any.
/// Returns false when there is no selection so the caller can propagate.
fn delete_selected_table_unit(weak_editor: &WeakEntity<Editor>, cx: &mut App) -> bool {
    let Some(editor) = weak_editor.upgrade() else {
        return false;
    };
    let Some(selection) = editor.read_with(cx, |editor, _| {
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.selected_table_unit.as_ref())
            .map(|selection| (selection.table_range.clone(), selection.unit))
    }) else {
        return false;
    };
    let (table_range, unit) = selection;
    editor.update(cx, |editor, cx| {
        let change = match unit {
            TableUnit::Row(row) => TableStructuralChange::DeleteRow(row),
            TableUnit::Column(column) => TableStructuralChange::DeleteColumn(column),
        };
        apply_table_structural_change(editor, &table_range, change, cx);
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.selected_table_unit = None;
        }
        cx.notify();
    });
    true
}

/// Writes the active cell editor's text back into the table source.
fn commit_active_cell(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(active) = editor
        .addon_mut::<LivePreviewAddon>()
        .and_then(|addon| addon.active_cell.take())
    else {
        return;
    };
    let text = active.editor.read(cx).text(cx).replace('\n', " ");
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let start = active.cell_range.start.to_offset(&snapshot);
    let end = active.cell_range.end.to_offset(&snapshot);
    if start > end {
        return;
    }
    let current: String = snapshot.text_for_range(start..end).collect();
    if current.trim() == text.trim() {
        cx.notify();
        return;
    }
    let text = text.trim();
    let mut pipes = unescaped_table_pipes(text);
    exclude_math_pipes(text, &mut pipes);
    let mut replacement = String::from(" ");
    let mut start_of_part = 0;
    for pipe in pipes {
        replacement.push_str(&text[start_of_part..pipe]);
        replacement.push('\\');
        start_of_part = pipe;
    }
    replacement.push_str(&text[start_of_part..]);
    replacement.push(' ');
    editor.buffer().update(cx, |multibuffer, cx| {
        multibuffer.edit([(start..end, replacement)], None, cx);
    });
    cx.notify();
}

fn unescaped_table_pipes(text: &str) -> Vec<usize> {
    let mut boundaries = Vec::new();
    let mut escaped = false;
    for (offset, byte) in text.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'|' {
            boundaries.push(offset);
        }
    }
    boundaries
}

fn exclude_math_pipes(text: &str, pipes: &mut Vec<usize>) {
    if pipes.is_empty() || !(text.contains('$') || text.contains(r"\(")) {
        return;
    }
    let formulas = cell_math_ranges(text);
    let mut formulas = formulas.iter().peekable();
    pipes.retain(|pipe| {
        while formulas.next_if(|(range, _)| range.end <= *pipe).is_some() {}
        !formulas
            .peek()
            .is_some_and(|(range, _)| range.contains(pipe))
    });
}

fn table_cell_ranges(text: &str, boundaries: &[usize]) -> Vec<Range<usize>> {
    let mut segments = Vec::new();
    let mut segment_start = 0;
    for &boundary in boundaries {
        segments.push(segment_start..boundary);
        segment_start = boundary + 1;
    }
    segments.push(segment_start..text.len());
    let is_blank = |range: &Range<usize>| {
        text.get(range.clone())
            .is_none_or(|segment| segment.trim().is_empty())
    };
    if segments.len() > 1 && is_blank(&segments[0]) {
        segments.remove(0);
    }
    if segments.len() > 1 && segments.last().is_some_and(is_blank) {
        segments.pop();
    }
    segments
}

fn table_alignments(line: &str) -> Option<Vec<CellAlignment>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed
        .split('|')
        .map(|cell| {
            let cell = cell.trim();
            let dashes = cell.strip_prefix(':').unwrap_or(cell);
            let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
            if dashes.is_empty() || !dashes.bytes().all(|byte| byte == b'-') {
                return None;
            }
            Some(match (cell.starts_with(':'), cell.ends_with(':')) {
                (true, true) => CellAlignment::Center,
                (true, false) => CellAlignment::Left,
                (false, true) => CellAlignment::Right,
                (false, false) => CellAlignment::None,
            })
        })
        .collect()
}

fn split_table_row_text(text: &str, columns: usize) -> (Vec<Range<usize>>, bool) {
    let mut pipes = unescaped_table_pipes(text);
    let cells = table_cell_ranges(text, &pipes);
    // Prices in adjacent cells can pair as math when parsed as a single line.
    // Keep the ordinary split whenever it already fits the delimiter row.
    if cells.len() > columns {
        let excess = cells.len() - columns;
        let original = pipes.len();
        exclude_math_pipes(text, &mut pipes);
        if original - pipes.len() == excess {
            return (table_cell_ranges(text, &pipes), true);
        }
    }
    (cells, false)
}

fn table_line(snapshot: &MultiBufferSnapshot, row: u32) -> (String, MultiBufferOffset) {
    let start = Point::new(row, 0).to_offset(snapshot);
    let end = Point::new(row, snapshot.line_len(MultiBufferRow(row))).to_offset(snapshot);
    (snapshot.text_for_range(start..end).collect(), start)
}

/// Parses the pipe table containing `near` straight from buffer text. Widget
/// click handlers must use this instead of the syntax tree: reparses are
/// asynchronous, so right after an edit the tree describes text that no
/// longer exists.
fn parse_table_at(
    snapshot: &MultiBufferSnapshot,
    near: MultiBufferOffset,
) -> Option<(Range<MultiBufferOffset>, TableStructure)> {
    let near = near.min(snapshot.len());
    let click_row = near.to_point(snapshot).row;
    let max_row = snapshot.max_point().row;
    let is_table_line = |row: u32| -> bool {
        let (text, _) = table_line(snapshot, row);
        !text.trim().is_empty() && text.contains('|')
    };

    if !is_table_line(click_row) {
        return None;
    }
    let mut first_row = click_row;
    while first_row > 0 && is_table_line(first_row - 1) {
        first_row -= 1;
    }
    let mut last_row = click_row;
    while last_row < max_row && is_table_line(last_row + 1) {
        last_row += 1;
    }
    // The block may over-extend into adjacent prose that happens to contain a
    // pipe; anchor on the delimiter row and take the line above as header.
    let (delimiter_row, alignments) = (first_row + 1..=last_row)
        .find_map(|row| Some((row, table_alignments(&table_line(snapshot, row).0)?)))?;
    parse_table_rows(
        snapshot,
        delimiter_row - 1,
        alignments,
        delimiter_row + 1..=last_row,
        false,
    )
}

fn parse_table_rows(
    snapshot: &MultiBufferSnapshot,
    header_row: u32,
    alignments: Vec<CellAlignment>,
    body_rows: impl Iterator<Item = u32>,
    require_math_header: bool,
) -> Option<(Range<MultiBufferOffset>, TableStructure)> {
    let split_row = |row| {
        let (text, start) = table_line(snapshot, row);
        let (cells, recovered) = split_table_row_text(&text, alignments.len());
        let cells: Vec<_> = cells
            .into_iter()
            .map(|range| {
                // Outward bias lets a cell's anchors survive its own rewrite.
                snapshot.anchor_before(MultiBufferOffset(start.0 + range.start))
                    ..snapshot.anchor_after(MultiBufferOffset(start.0 + range.end))
            })
            .collect();
        (cells, recovered)
    };
    let (header, recovered) = split_row(header_row);
    if require_math_header && !recovered {
        return None;
    }
    let mut rows = Vec::new();
    let mut last_row = header_row + 1;
    for row in body_rows {
        rows.push(split_row(row).0);
        last_row = row;
    }

    let mut header = header;
    let columns = header
        .len()
        .max(rows.iter().map(|row| row.len()).max().unwrap_or(0));
    let sentinel = || Anchor::Min..Anchor::Min;
    header.resize_with(columns, sentinel);
    for row in &mut rows {
        row.resize_with(columns, sentinel);
    }

    let table_start = Point::new(header_row, 0).to_offset(snapshot);
    let table_end =
        Point::new(last_row, snapshot.line_len(MultiBufferRow(last_row))).to_offset(snapshot);
    Some((
        table_start..table_end,
        TableStructure {
            header,
            alignments,
            rows,
        },
    ))
}

#[derive(Clone, Copy)]
enum TableStructuralChange {
    AddColumn,
    AddRow,
    MoveRow {
        from: usize,
        to: usize,
    },
    MoveColumn {
        from: usize,
        to: usize,
    },
    DeleteRow(usize),
    DeleteColumn(usize),
    /// Rewrites the table without structural additions, materializing any
    /// cells the source omitted.
    Normalize,
}

/// Finds the table currently at `table_range` by parsing live buffer text.
fn fresh_table_at(
    editor: &Editor,
    table_range: &Range<Anchor>,
    cx: &App,
) -> Option<(Range<MultiBufferOffset>, TableStructure)> {
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    parse_table_at(&snapshot, table_range.start.to_offset(&snapshot))
        .or_else(|| parse_table_at(&snapshot, table_range.end.to_offset(&snapshot)))
}

/// Rebuilds the whole table source with an added row or column, normalized.
/// Resolves the table fresh at call time rather than trusting the caller's
/// captured structure.
fn apply_table_structural_change(
    editor: &mut Editor,
    stale_table_range: &Range<Anchor>,
    change: TableStructuralChange,
    cx: &mut Context<Editor>,
) {
    commit_active_cell(editor, cx);
    let Some((table_offsets, structure)) = fresh_table_at(editor, stale_table_range, cx) else {
        log::warn!(
            "markdown live preview: no table found at click position; ignoring structural change"
        );
        return;
    };
    let structure = &structure;
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let cell_text = |range: &Range<Anchor>| -> String {
        let start = range.start.to_offset(&snapshot);
        let end = range.end.to_offset(&snapshot);
        let text: String = snapshot.text_for_range(start..end).collect();
        text.trim().to_string()
    };

    let mut header: Vec<String> = structure.header.iter().map(&cell_text).collect();
    let mut alignments = structure.alignments.clone();
    let mut rows: Vec<Vec<String>> = structure
        .rows
        .iter()
        .map(|row| row.iter().map(&cell_text).collect())
        .collect();

    match change {
        TableStructuralChange::AddColumn => {
            header.push(String::new());
            alignments.push(CellAlignment::None);
            for row in &mut rows {
                row.push(String::new());
            }
        }
        TableStructuralChange::AddRow => {
            rows.push(vec![String::new(); header.len()]);
        }
        TableStructuralChange::MoveRow { from, to } => {
            if from < rows.len() && to < rows.len() {
                let row = rows.remove(from);
                rows.insert(to, row);
            }
        }
        TableStructuralChange::MoveColumn { from, to } => {
            if from < header.len() && to < header.len() {
                let cell = header.remove(from);
                header.insert(to, cell);
                if from < alignments.len() && to < alignments.len() {
                    let alignment = alignments.remove(from);
                    alignments.insert(to, alignment);
                }
                for row in &mut rows {
                    if from < row.len() && to < row.len() {
                        let cell = row.remove(from);
                        row.insert(to, cell);
                    }
                }
            }
        }
        TableStructuralChange::DeleteRow(index) => {
            if index < rows.len() {
                rows.remove(index);
            }
        }
        TableStructuralChange::DeleteColumn(index) => {
            if header.len() > 1 && index < header.len() {
                header.remove(index);
                if index < alignments.len() {
                    alignments.remove(index);
                }
                for row in &mut rows {
                    if index < row.len() {
                        row.remove(index);
                    }
                }
            }
        }
        TableStructuralChange::Normalize => {}
    }

    let columns = header.len();
    alignments.resize(columns, CellAlignment::None);
    for row in &mut rows {
        row.resize(columns, String::new());
    }

    let format_row = |cells: &[String]| -> String {
        let mut line = String::from("|");
        for cell in cells {
            line.push(' ');
            if cell.is_empty() {
                line.push(' ');
            } else {
                line.push_str(cell);
            }
            line.push_str(" |");
        }
        line
    };
    let delimiter: String = {
        let mut line = String::from("|");
        for alignment in &alignments {
            let marker = match alignment {
                CellAlignment::None => " --- ",
                CellAlignment::Left => " :-- ",
                CellAlignment::Center => " :-: ",
                CellAlignment::Right => " --: ",
            };
            line.push_str(marker);
            line.push('|');
        }
        line
    };

    let mut source = format_row(&header);
    source.push('\n');
    source.push_str(&delimiter);
    for row in &rows {
        source.push('\n');
        source.push_str(&format_row(row));
    }

    editor.buffer().update(cx, |multibuffer, cx| {
        multibuffer.edit([(table_offsets.start..table_offsets.end, source)], None, cx);
    });
}

/// The editable table widget: rendered grid, click-to-edit cells, and
/// add-row/add-column affordances.
#[allow(clippy::too_many_arguments)]
/// A run of a table cell's text: Markdown, or an inline formula, which the
/// `markdown` crate does not render.
enum CellSegment<'a> {
    Text {
        text: &'a str,
        /// Where `text` starts in the cell.
        start: usize,
        space_before: bool,
        space_after: bool,
    },
    Math {
        source: &'a str,
        /// Where the formula, closing delimiter included, ends in the cell.
        end: usize,
    },
}

/// Splits a cell's text around its `$...$` and `\(...\)` formulas, with the
/// same delimiter rules as the editor's inline math. pulldown-cmark finds the
/// dollar ones, so a `$` inside a code span or escaped as `\$` stays text. A
/// cell is one line, so `\[...\]` there is never display math.
fn split_cell_math(text: &str) -> Vec<CellSegment<'_>> {
    let formulas = cell_math_ranges(text);
    if formulas.is_empty() {
        return vec![CellSegment::Text {
            text,
            start: 0,
            space_before: false,
            space_after: false,
        }];
    }

    let mut segments = Vec::new();
    let mut cursor = 0;
    for (construct, source) in formulas {
        if let Some(between) = text.get(cursor..construct.start) {
            push_cell_text(&mut segments, between, cursor);
        }
        if let Some(source) = text.get(source) {
            segments.push(CellSegment::Math {
                source,
                end: construct.end,
            });
        }
        cursor = construct.end;
    }
    if let Some(rest) = text.get(cursor..) {
        push_cell_text(&mut segments, rest, cursor);
    }
    segments
}

fn cell_math_ranges(text: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let mut formulas = Vec::new();
    let mut code = Vec::new();
    let parser = pulldown_cmark::Parser::new_ext(text, pulldown_cmark::Options::ENABLE_MATH);
    for (event, range) in parser.into_offset_iter() {
        // A cell is one line, so `$$...$$` renders inline there, as it does
        // mid-line in the editor; only single-`$` math needs tight delimiters.
        let source = match event {
            pulldown_cmark::Event::Code(_) => {
                code.push(range);
                continue;
            }
            pulldown_cmark::Event::InlineMath(source) => {
                if source.starts_with(char::is_whitespace)
                    || source.ends_with(char::is_whitespace)
                    || closes_before_digit(text, range.end)
                {
                    continue;
                }
                source
            }
            pulldown_cmark::Event::DisplayMath(source) => source,
            _ => continue,
        };
        if source.trim().is_empty() {
            continue;
        }
        let delimiter = text.get(range.clone()).map_or(1, |construct| {
            construct.len() - construct.trim_start_matches('$').len()
        });
        let (Some(source_start), Some(source_end)) = (
            range.start.checked_add(delimiter),
            range.end.checked_sub(delimiter),
        ) else {
            continue;
        };
        if source_start < source_end {
            formulas.push((range, source_start..source_end));
        }
    }
    let taken: Vec<Range<usize>> = code
        .into_iter()
        .chain(formulas.iter().map(|(construct, _)| construct.clone()))
        .collect();
    for (construct, source) in inline_bracket_math(text) {
        if !taken
            .iter()
            .any(|span| span.start < construct.end && construct.start < span.end)
        {
            formulas.push((construct, source));
        }
    }
    formulas.sort_by_key(|(construct, _)| construct.start);
    formulas
}

/// The `\(...\)` formulas of one line of text, as (construct, source) byte
/// ranges. A delimiter's backslash must not itself be escaped, so `\\(` is a
/// backslash and a parenthesis.
fn inline_bracket_math(text: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let is_delimiter = |index: usize, delimiter: &str| {
        text.get(index..)
            .is_some_and(|rest| rest.starts_with(delimiter))
            && text[..index]
                .bytes()
                .rev()
                .take_while(|&byte| byte == b'\\')
                .count()
                % 2
                == 0
    };
    let mut formulas = Vec::new();
    let mut search_from = 0;
    while let Some(offset) = text.get(search_from..).and_then(|rest| rest.find(r"\(")) {
        let open = search_from + offset;
        search_from = open + 2;
        if !is_delimiter(open, r"\(") {
            continue;
        }
        let mut close_search = open + 2;
        let close = loop {
            let Some(offset) = text.get(close_search..).and_then(|rest| rest.find(r"\)")) else {
                break None;
            };
            let candidate = close_search + offset;
            if is_delimiter(candidate, r"\)") {
                break Some(candidate);
            }
            close_search = candidate + 2;
        };
        let Some(close) = close else {
            break;
        };
        // As in the editor, a later opener means this one was a stray escape.
        let open = text[open + 2..close]
            .match_indices(r"\(")
            .map(|(offset, _)| open + 2 + offset)
            .filter(|&candidate| is_delimiter(candidate, r"\("))
            .last()
            .unwrap_or(open);
        if text[open + 2..close].trim().is_empty() {
            continue;
        }
        formulas.push((open..close + 2, open + 2..close));
        search_from = close + 2;
    }
    formulas
}

/// Pandoc's rule for single-`$` math: a closing `$` followed by a digit is a
/// price, not a delimiter, so "$0.20 / $0.80 ≈ **$1.00**" stays prose even
/// though `$0.80 ≈ **$` has no space inside either delimiter.
fn closes_before_digit(text: &str, close_end: usize) -> bool {
    text.get(close_end..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|character| character.is_ascii_digit())
}

fn push_cell_text<'a>(segments: &mut Vec<CellSegment<'a>>, text: &'a str, start: usize) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    segments.push(CellSegment::Text {
        text: trimmed,
        start: start + text.len() - text.trim_start().len(),
        space_before: text.starts_with(char::is_whitespace),
        space_after: text.ends_with(char::is_whitespace),
    });
}

/// What a table cell draws: its Markdown runs and the formulas between them.
enum CellPiece {
    Text {
        markdown: Entity<Markdown>,
        /// Where the run starts in the cell, once its wikilinks are rewritten.
        start: usize,
        rewrites: Arc<[WikilinkRewrite]>,
        space_before: bool,
        space_after: bool,
    },
    Math {
        key: MathKey,
        /// Where the formula ends in the cell's source.
        source_end: usize,
    },
}

fn render_cell_pieces(
    cell_id: SharedString,
    pieces: &[CellPiece],
    pressed_offset: &Rc<std::cell::Cell<Option<usize>>>,
    markdown_element: &dyn Fn(&Entity<Markdown>, usize, &Arc<[WikilinkRewrite]>) -> MarkdownElement,
) -> AnyElement {
    // `min_w_0` is load-bearing: as a flex item the markdown container would
    // otherwise take its min-content width, which for text measured without a
    // definite width is the whole unwrapped line. The cell itself still
    // shrinks to its column share, so long content spills over the border
    // instead of wrapping.
    if let [
        CellPiece::Text {
            markdown,
            start,
            rewrites,
            ..
        },
    ] = pieces
    {
        return div()
            .min_w_0()
            .child(markdown_element(markdown, *start, rewrites))
            .into_any_element();
    }
    h_flex()
        .min_w_0()
        .flex_wrap()
        .children(pieces.iter().enumerate().map(|(index, piece)| {
            match piece {
                CellPiece::Text {
                    markdown,
                    start,
                    rewrites,
                    space_before,
                    space_after,
                } => div()
                    .debug_selector({
                        let cell_id = cell_id.clone();
                        move || format!("{cell_id}-piece-{index}")
                    })
                    .min_w_0()
                    .when(*space_before && index > 0, |this| this.ml(rems(0.3)))
                    .when(*space_after && index + 1 < pieces.len(), |this| {
                        this.mr(rems(0.3))
                    })
                    .child(markdown_element(markdown, *start, rewrites))
                    .into_any_element(),
                CellPiece::Math { key, source_end } => {
                    let key = key.clone();
                    let source_end = *source_end;
                    let pressed_offset = pressed_offset.clone();
                    let piece_id = SharedString::from(format!("{cell_id}-piece-{index}"));
                    let formula = at_editor_font_size(move |font_size, cx| {
                        match cx
                            .try_global::<MathCache>()
                            .and_then(|cache| cache.entries.get(&key))
                        {
                            Some(MathEntry::Ready {
                                svg: document,
                                baseline_fraction,
                                width_em,
                                height_em,
                            }) => {
                                // The row centers its pieces, as the editor
                                // centers inline elements in a line, so the
                                // placeholder's padding puts the formula's
                                // baseline on the text's here too.
                                let layout = InlineMathLayout::new(
                                    *baseline_fraction,
                                    *width_em,
                                    *height_em,
                                    font_size,
                                    cx,
                                );
                                div()
                                    .debug_selector(move || piece_id.to_string())
                                    .flex_none()
                                    .h(layout.element_height())
                                    .w(layout.width)
                                    .pt(layout.pad_top)
                                    .pb(layout.pad_bottom)
                                    .child(
                                        svg()
                                            .data(document)
                                            .text_color(cx.theme().colors().editor_foreground)
                                            .h(layout.height)
                                            .w(layout.width),
                                    )
                                    .into_any_element()
                            }
                            entry => math_source_fallback(
                                ElementId::Name(piece_id),
                                format!("${}$", key.source).into(),
                                entry,
                                font_size,
                                cx,
                            ),
                        }
                    });
                    div()
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            pressed_offset.set(Some(source_end));
                        })
                        .child(formula)
                        .into_any_element()
                }
            }
        }))
        .into_any_element()
}

/// Draws a cell's editor over the exact area its rendered text had, so that
/// opening a cell neither rewraps the text nor moves it.
fn render_cell_editor(
    editor: Entity<Editor>,
    content_width: Pixels,
    alignment: CellAlignment,
    window: &Window,
    cx: &App,
) -> AnyElement {
    // An auto-height editor wraps two `em_width`s short of its own width, which
    // would send the last word of a full line to the next one. Give it that
    // much more room than the text had, and clip what hangs over.
    let wrap_reserve = {
        let font_size = theme_settings::ThemeSettings::get_global(cx).buffer_font_size(cx);
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&note_font(cx));
        text_system
            .em_width(font_id, font_size)
            .unwrap_or_else(|_| text_system.em_layout_width(font_id, font_size))
            * 2.
    };
    let overhang_left = match alignment {
        CellAlignment::Center => wrap_reserve / 2.,
        CellAlignment::Right => wrap_reserve,
        _ => gpui::px(0.),
    };
    // Reaching into the cell's right padding leaves room for a cursor at the
    // end of a full line.
    div()
        .flex_none()
        .w(content_width + window.rem_size() / 2.)
        .mr(rems(-0.5))
        .overflow_hidden()
        .child(
            div()
                .debug_selector(|| "mdlp-cell-editor".into())
                .w(content_width + wrap_reserve)
                .ml(-overhang_left)
                .child(editor),
        )
        .into_any_element()
}

/// The part of the window the editor shows a table in: its top and height.
type TableViewport = Rc<std::cell::Cell<Option<(gpui::Pixels, gpui::Pixels)>>>;

/// Records the visible area for [`TableRows`]. This has to sit outside the
/// table's own scroll container, which narrows the content mask to itself.
///
/// The editor masks blocks behind its sticky scroll lines only while painting,
/// after the header has been placed. `covered_top` carries that height, in
/// whole pixels, over to the next frame, which is requested whenever it changes.
fn record_table_viewport(viewport: TableViewport, covered_top: Arc<AtomicU32>) -> impl IntoElement {
    gpui::canvas(
        {
            let covered_top = covered_top.clone();
            move |_, window, _| {
                let mask = window.content_mask().bounds;
                let covered = px(covered_top.load(Relaxed) as f32);
                viewport.set(Some((mask.top() + covered, mask.size.height - covered)));
                mask.top()
            }
        },
        move |_, unmasked_top, window, _| {
            let covered = f32::from(window.content_mask().bounds.top() - unmasked_top);
            let covered = covered.ceil() as u32;
            if covered_top.swap(covered, Relaxed) != covered {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .size_0()
}

/// How far down a table's header moves to stay at the top of the viewport
/// while the table's rows scroll under it.
fn pinned_header_shift(
    header: gpui::Bounds<gpui::Pixels>,
    rows_bottom: gpui::Pixels,
    viewport_top: gpui::Pixels,
    viewport_height: gpui::Pixels,
    edited_row: Option<gpui::Bounds<gpui::Pixels>>,
) -> gpui::Pixels {
    if header.size.height > viewport_height / 2. {
        return gpui::Pixels::ZERO;
    }
    let shift = (viewport_top - header.top())
        .min(rows_bottom - header.bottom())
        .max(gpui::Pixels::ZERO);
    let covers_edited_row = edited_row.is_some_and(|row| {
        row.top() < header.bottom() + shift && row.bottom() > header.top() + shift
    });
    if covers_edited_row {
        gpui::Pixels::ZERO
    } else {
        shift
    }
}

/// A table's header and rows, stacked. The header is placed and painted last,
/// so that it is above the rows once it is pinned.
struct TableRows {
    header: gpui::AnyElement,
    rows: Vec<gpui::AnyElement>,
    /// The row with an open cell editor, which the header must not cover.
    edited_row: Option<usize>,
    width: gpui::Pixels,
    background: gpui::Hsla,
    viewport: TableViewport,
}

impl gpui::Element for TableRows {
    type RequestLayoutState = (gpui::LayoutId, Vec<gpui::LayoutId>);
    /// The header's bounds while it is pinned.
    type PrepaintState = Option<gpui::Bounds<gpui::Pixels>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let header = self.header.request_layout(window, cx);
        let rows = self
            .rows
            .iter_mut()
            .map(|row| row.request_layout(window, cx))
            .collect::<Vec<_>>();
        let mut style = gpui::Style {
            display: gpui::Display::Flex,
            flex_direction: gpui::FlexDirection::Column,
            flex_shrink: 0.,
            ..Default::default()
        };
        style.size.width = self.width.into();
        let children = std::iter::once(header).chain(rows.iter().copied());
        (window.request_layout(style, children, cx), (header, rows))
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        (header_layout, row_layouts): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        for row in &mut self.rows {
            row.prepaint(window, cx);
        }

        let header = window.layout_bounds(*header_layout);
        let edited_row = self
            .edited_row
            .and_then(|row| row_layouts.get(row))
            .map(|layout| window.layout_bounds(*layout));
        let shift = self
            .viewport
            .get()
            .map_or(gpui::Pixels::ZERO, |(top, height)| {
                pinned_header_shift(header, bounds.bottom(), top, height, edited_row)
            });
        if shift == gpui::Pixels::ZERO {
            self.header.prepaint(window, cx);
            return None;
        }

        let offset = gpui::point(gpui::Pixels::ZERO, shift);
        let pinned = header + offset;
        // Keeps the mouse from reaching the rows underneath. A drag is let
        // through, because the table itself, also underneath, takes the drop.
        if !cx.has_active_drag() {
            window.insert_hitbox(pinned, gpui::HitboxBehavior::BlockMouseExceptScroll);
        }
        window.with_element_offset(offset, |window| self.header.prepaint(window, cx));
        Some(pinned)
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        pinned: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in &mut self.rows {
            row.paint(window, cx);
        }
        if let Some(pinned) = pinned {
            window.paint_quad(gpui::fill(*pinned, self.background));
        }
        self.header.paint(window, cx);
    }
}

fn render_table_block(
    structure: TableStructure,
    header_markdown: Vec<Vec<CellPiece>>,
    rows_markdown: Vec<Vec<Vec<CellPiece>>>,
    column_metrics: Vec<TableColumnMetrics>,
    editor: WeakEntity<Editor>,
    table_range: Range<Anchor>,
    indent_columns: u32,
) -> RenderBlock {
    let covered_top = Arc::new(AtomicU32::new(0));
    Arc::new(move |block_cx| {
        let style = {
            let mut style = block_markdown_style(block_cx.window, block_cx.app);
            style.height_is_multiple_of_line_height = true;
            // An editor rounds its line height to whole pixels and rendered
            // markdown does not, so a wrapped cell would change height
            // whenever its editor opens.
            style.base_text_style.line_height = block_cx.line_height.into();
            style.container_style.text.line_height = Some(block_cx.line_height.into());
            style
        };
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        let max_width = block_cx.max_width;
        // `max_width` includes the editor's horizontal scroll range, so any
        // long line in the buffer would stretch the table with it. Cap the
        // grid at the editor's visible width instead and scroll the overflow
        // inside the block: replace blocks never extend the editor's own
        // scroll range, so content past the viewport would be unreachable.
        let visible_width = editor
            .upgrade()
            .and_then(|entity| {
                entity
                    .read(block_cx.app)
                    .last_bounds()
                    .map(|bounds| bounds.size.width)
            })
            .unwrap_or(max_width);
        let grid_max_width =
            (visible_width - gutter_width - block_cx.margins.right - gpui::px(38.))
                .max(gpui::px(200.));
        let colors = block_cx.app.theme().colors().clone();
        // Where in its cell's source the current press landed, once a piece of
        // the cell has claimed it.
        let pressed_offset = Rc::new(std::cell::Cell::new(None::<usize>));
        let cell_markdown_element = |markdown: &Entity<Markdown>,
                                     start: usize,
                                     rewrites: &Arc<[WikilinkRewrite]>,
                                     alignment: CellAlignment| {
            let editor = editor.clone();
            let pressed_offset = pressed_offset.clone();
            let rewrites = rewrites.clone();
            let mut style = style.clone();
            style.base_text_style.text_align = alignment.text_align();
            MarkdownElement::new(markdown.clone(), style)
                .on_url_click(move |url, window, cx| {
                    open_rendered_link(&editor, &url, None, window, cx)
                })
                // Reported only for a press off any link. Blocking it keeps
                // the markdown from taking focus for a selection; the cell's
                // own press handler opens the cell editor instead.
                .on_source_click(move |source_index, _, _, _| {
                    pressed_offset.set(Some(offset_before_rewrites(
                        &rewrites,
                        start + source_index,
                    )));
                    true
                })
        };

        let (active_range, active_editor) = editor
            .upgrade()
            .and_then(|entity| {
                let editor_ref = entity.read(block_cx.app);
                let snapshot = editor_ref
                    .buffer()
                    .read(block_cx.app)
                    .snapshot(block_cx.app);
                editor_ref
                    .addon::<LivePreviewAddon>()
                    .and_then(|addon| addon.active_cell.as_ref())
                    .map(|cell| {
                        (
                            Some(
                                cell.cell_range.start.to_offset(&snapshot).0
                                    ..cell.cell_range.end.to_offset(&snapshot).0,
                            ),
                            Some(cell.editor.clone()),
                        )
                    })
            })
            .unwrap_or((None, None));
        let resolved = editor.upgrade().map(|entity| {
            entity
                .read(block_cx.app)
                .buffer()
                .read(block_cx.app)
                .snapshot(block_cx.app)
        });
        let selected_cells =
            editor
                .upgrade()
                .zip(resolved.as_ref())
                .and_then(|(entity, snapshot)| {
                    let selection = entity
                        .read(block_cx.app)
                        .addon::<LivePreviewAddon>()?
                        .selected_cells
                        .as_ref()?;
                    (selection.table_range.start.to_offset(snapshot)
                        == table_range.start.to_offset(snapshot))
                    .then(|| (selection.grid_rows(), selection.columns()))
                });
        let (selected_unit, drag_source_unit, drop_boundary) = editor
            .upgrade()
            .zip(resolved.as_ref())
            .and_then(|(entity, snapshot)| {
                let addon = entity.read(block_cx.app).addon::<LivePreviewAddon>()?;
                let table_start = table_range.start.to_offset(snapshot);
                let unit_in_this_table = |selection: &Option<TableUnitSelection>| {
                    selection
                        .as_ref()
                        .filter(|selection| {
                            selection.table_range.start.to_offset(snapshot) == table_start
                        })
                        .map(|selection| selection.unit)
                };
                let dragging = block_cx.app.has_active_drag();
                let boundary = addon
                    .drop_boundary
                    .as_ref()
                    .filter(|(range, _)| range.start.to_offset(snapshot) == table_start)
                    .map(|(_, boundary)| *boundary)
                    .filter(|_| dragging);
                Some((
                    unit_in_this_table(&addon.selected_table_unit),
                    unit_in_this_table(&addon.drag_source).filter(|_| dragging),
                    boundary,
                ))
            })
            .unwrap_or((None, None, None));

        // Fixed per-column widths keep every row's cells aligned without
        // flex growth: growing distributed leftover space equally, which
        // ballooned short columns whenever the block was wider than the
        // table's content.
        // Cells render in the buffer font, so the per-character budget has to
        // come from that font's own advance: a fixed estimate wraps every
        // header as soon as the buffer font is larger than the guess.
        // `block_cx.em_width` is the ink width of `m`, narrower than the
        // advance, so it would still wrap.
        let character_width = {
            let settings = theme_settings::ThemeSettings::get_global(block_cx.app);
            let font = note_font(block_cx.app);
            let font_size = settings.buffer_font_size(block_cx.app);
            let text_system = block_cx.window.text_system();
            let font_id = text_system.resolve_font(&font);
            text_system
                .ch_advance(font_id, font_size)
                .log_err()
                .unwrap_or(block_cx.em_width)
        };
        // `px_2` on both sides, plus the cell border and rounding slack.
        let cell_padding = block_cx.window.rem_size() + gpui::px(6.);
        let column_width =
            move |characters: f32| (character_width * characters + cell_padding).max(gpui::px(48.));
        let handle_width = gpui::px(14.);
        // The grid needs its explicit content width: fixed-width cells only
        // overflow their rows visually, so without it the scroll container
        // measures no overflow and refuses to scroll.
        let column_widths =
            fit_table_column_widths(&column_metrics, grid_max_width - handle_width, column_width);
        let fallback_column_width = column_width(8.);
        let grid_width = column_widths
            .iter()
            .fold(handle_width, |total, width| total + *width);

        let render_cell = |cell_range: &Range<Anchor>,
                           pieces: &[CellPiece],
                           column: usize,
                           data_row: Option<usize>| {
            let is_header = data_row.is_none();
            let unit_covers_cell = |unit: Option<TableUnit>| match unit {
                Some(TableUnit::Row(row)) => data_row == Some(row),
                Some(TableUnit::Column(unit_column)) => column == unit_column,
                None => false,
            };
            let in_selected_unit = unit_covers_cell(selected_unit);
            let grid_row = data_row.map_or(0, |row| row + 1);
            let position = (grid_row, column);
            // Which outer edges of the selected rectangle this cell sits on.
            let selection_edges = selected_cells
                .as_ref()
                .filter(|(rows, columns)| rows.contains(&grid_row) && columns.contains(&column))
                .map(|(rows, columns)| {
                    (
                        grid_row == *rows.start(),
                        column == *columns.end(),
                        grid_row == *rows.end(),
                        column == *columns.start(),
                    )
                });
            // The dragged unit gets the tint only: recoloring its borders
            // reads as a second insertion line.
            let is_drag_source_cell = unit_covers_cell(drag_source_unit);
            // Full-height line exactly on the insertion boundary. Boundary b
            // draws on the left edge of column b; the end boundary draws on
            // the right edge of the last column.
            let column_insertion = match (drag_source_unit, drop_boundary) {
                (Some(TableUnit::Column(_)), Some(TableBoundary::Column(boundary))) => {
                    if boundary == column {
                        Some(false)
                    } else if boundary == structure.header.len()
                        && column + 1 == structure.header.len()
                    {
                        Some(true)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let width = column_widths
                .get(column)
                .copied()
                .unwrap_or(fallback_column_width);
            let is_active = match (&resolved, &active_range) {
                (Some(snapshot), Some(active)) => {
                    let start = cell_range.start.to_offset(snapshot).0;
                    let end = cell_range.end.to_offset(snapshot).0;
                    *active == (start..end)
                }
                _ => false,
            };
            let alignment = structure
                .alignments
                .get(column)
                .copied()
                .unwrap_or(CellAlignment::None);

            let is_sentinel = cell_range.start == Anchor::Min && cell_range.end == Anchor::Min;
            let mut cell = div()
                .debug_selector(|| {
                    format!(
                        "mdlp-cell-{}-{column}",
                        data_row
                            .map(|row| row.to_string())
                            .unwrap_or_else(|| "h".into())
                    )
                })
                .flex_none()
                .w(width)
                .px_2()
                .py_1()
                .min_h(block_cx.line_height + gpui::px(10.))
                .border_r_1()
                .border_b_1()
                .when(column == 0, |this| this.border_l_1())
                .when(is_header, |this| this.border_t_1())
                .border_color(colors.border_variant)
                .flex()
                .items_center()
                .map(|this| match alignment {
                    CellAlignment::Center => this.justify_center(),
                    CellAlignment::Right => this.justify_end(),
                    _ => this,
                })
                .when(is_header, |this| {
                    this.bg(colors.elevated_surface_background)
                        .font_weight(FontWeight::BOLD)
                })
                .when(in_selected_unit, |this| {
                    this.bg(colors.element_selected)
                        .border_color(colors.border_focused)
                })
                .when(is_drag_source_cell, |this| this.bg(colors.element_selected))
                .when_some(selection_edges, |this, (top, right, bottom, left)| {
                    // Overlay, not the cell's own borders, which draw only
                    // the right and bottom grid lines.
                    let outline = div()
                        .absolute()
                        .top(gpui::px(-1.))
                        .bottom(gpui::px(-1.))
                        .left(gpui::px(-1.))
                        .right(gpui::px(-1.))
                        .border_color(colors.border_focused)
                        .when(top, |outline| outline.border_t_2())
                        .when(right, |outline| outline.border_r_2())
                        .when(bottom, |outline| outline.border_b_2())
                        .when(left, |outline| outline.border_l_2());
                    this.relative().bg(colors.element_selected).child(outline)
                })
                .capture_any_mouse_down({
                    let weak = editor.clone();
                    let cell_table_range = table_range.clone();
                    move |event, _, cx| {
                        if event.button != MouseButton::Left {
                            return;
                        }
                        weak.update(cx, |editor, _| {
                            if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                                addon.cell_press = Some((cell_table_range.clone(), position));
                            }
                        })
                        .log_err();
                    }
                })
                .on_mouse_move({
                    let weak = editor.clone();
                    let cell_table_range = table_range.clone();
                    move |event, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        extend_cell_selection(&weak, &cell_table_range, position, window, cx);
                    }
                })
                .when_some(column_insertion, |this, after| {
                    // Overlay, not a border: borders recolor the cell's own
                    // grid lines and shift layout; an absolute bar draws one
                    // continuous line on the boundary.
                    let bar = div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(gpui::px(3.))
                        .bg(colors.border_focused);
                    this.relative().child(if after {
                        bar.right(gpui::px(-2.))
                    } else {
                        bar.left(gpui::px(-2.))
                    })
                })
                .on_drag_move::<TableColumnDrag>({
                    let weak = editor.clone();
                    let cell_table_range = table_range.clone();
                    move |event, _, cx| {
                        if !event.bounds.contains(&event.event.position) {
                            return;
                        }
                        if event.drag(cx).table_start != cell_table_range.start {
                            return;
                        }
                        // Pointer-side precision: the near half of a column
                        // targets the boundary before it, the far half after.
                        let after = event.event.position.x > event.bounds.center().x;
                        let boundary = TableBoundary::Column(column + usize::from(after));
                        set_drop_boundary(&weak, &cell_table_range, boundary, cx);
                    }
                });

            if is_active && let Some(active_editor) = active_editor.clone() {
                let border_width = gpui::px(if column == 0 { 2. } else { 1. });
                cell = cell.child(render_cell_editor(
                    active_editor,
                    width - block_cx.window.rem_size() - border_width,
                    alignment,
                    block_cx.window,
                    block_cx.app,
                ));
            } else if is_sentinel {
                // Clicking a cell the source omitted first rewrites the table
                // in normalized form so the cell exists to edit.
                let weak = editor.clone();
                let normalize_range = table_range.clone();
                cell =
                    cell.cursor_text()
                        .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                            cx.stop_propagation();
                            weak.update(cx, |editor, cx| {
                                apply_table_structural_change(
                                    editor,
                                    &normalize_range,
                                    TableStructuralChange::Normalize,
                                    cx,
                                );
                            })
                            .log_err();
                        });
            } else {
                let weak = editor.clone();
                let cell_range = cell_range.clone();
                cell = cell
                    // `min_w_0` is load-bearing: as a flex item the markdown
                    // container would otherwise take its min-content width,
                    // which for text measured without a definite width is the
                    // whole unwrapped line. The cell itself still shrinks to
                    // its column share, so long content spills over the border
                    // instead of wrapping.
                    .child(render_cell_pieces(
                        format!(
                            "mdlp-cell-{}-{column}",
                            data_row
                                .map(|row| row.to_string())
                                .unwrap_or_else(|| "h".into())
                        )
                        .into(),
                        pieces,
                        &pressed_offset,
                        &|markdown, start, rewrites| {
                            cell_markdown_element(markdown, start, rewrites, alignment)
                        },
                    ))
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, {
                        let pressed_offset = pressed_offset.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            // The cell's markdown sees the press first and
                            // claims any press on its text. One it did not
                            // report as plain text landed on a link, which it
                            // opens on release, so the cell stays rendered.
                            let cursor = pressed_offset.take();
                            if window.default_prevented() && cursor.is_none() {
                                return;
                            }
                            start_cell_edit(weak.clone(), cell_range.clone(), cursor, window, cx);
                        }
                    });
            }
            cell
        };

        let record_press = {
            let weak = editor.clone();
            move |event: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| {
                // Record only — no notify. A re-render here would tear down
                // the per-frame listeners that arm the drag gesture.
                let position = event.position;
                weak.update(cx, |editor, _| {
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        addon.handle_press = Some(position);
                    }
                })
                .log_err();
            }
        };
        let select_unit = |unit: TableUnit| {
            let weak = editor.clone();
            let unit_table_range = table_range.clone();
            move |event: &gpui::MouseUpEvent, window: &mut Window, cx: &mut App| {
                weak.update(cx, |editor, cx| {
                    let Some(press) = editor
                        .addon_mut::<LivePreviewAddon>()
                        .and_then(|addon| addon.handle_press.take())
                    else {
                        return;
                    };
                    // A real drag ends far from where it started; only a
                    // click (press + release in place) selects.
                    if (event.position - press).magnitude() > 4. {
                        return;
                    }
                    commit_active_cell(editor, cx);
                    // The table swallows mouse downs, so nothing else gives
                    // the main editor focus for Copy/Cut/Delete to reach it.
                    refocus_main_editor(editor, window, cx);
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        addon.selected_cells = None;
                        let already = addon
                            .selected_table_unit
                            .as_ref()
                            .is_some_and(|selection| selection.unit == unit);
                        addon.selected_table_unit = (!already).then(|| TableUnitSelection {
                            table_range: unit_table_range.clone(),
                            unit,
                        });
                    }
                    cx.notify();
                })
                .log_err();
            }
        };
        let handle_pill = |selected: bool| {
            div()
                .rounded_sm()
                .bg(if selected {
                    colors.border_focused
                } else {
                    colors.element_hover
                })
                .when(!selected, |this| {
                    this.opacity(0.)
                        .group_hover("mdlp-table", |this| this.opacity(1.))
                })
        };

        let mut grid = v_flex().flex_none().w(grid_width);
        // Column handles.
        grid = grid.child(h_flex().child(div().w(handle_width)).children(
            structure.header.iter().enumerate().map(|(column, _)| {
                let width = column_widths
                    .get(column)
                    .copied()
                    .unwrap_or(fallback_column_width);
                let selected = selected_unit == Some(TableUnit::Column(column));
                div()
                    .id(("mdlp-column-handle", column))
                    .debug_selector(|| format!("mdlp-column-handle-{column}"))
                    .flex_none()
                    .w(width)
                    .h(gpui::px(10.))
                    .px_2()
                    .cursor_pointer()
                    .child(
                        handle_pill(selected)
                            .w_full()
                            .h(gpui::px(4.))
                            .mt(gpui::px(3.)),
                    )
                    .on_mouse_down(MouseButton::Left, record_press.clone())
                    .on_mouse_up(MouseButton::Left, select_unit(TableUnit::Column(column)))
                    .on_drag_move::<TableColumnDrag>({
                        let weak = editor.clone();
                        let strip_table_range = table_range.clone();
                        move |event, _, cx| {
                            if !event.bounds.contains(&event.event.position) {
                                return;
                            }
                            if event.drag(cx).table_start != strip_table_range.start {
                                return;
                            }
                            let after = event.event.position.x > event.bounds.center().x;
                            let boundary = TableBoundary::Column(column + usize::from(after));
                            set_drop_boundary(&weak, &strip_table_range, boundary, cx);
                        }
                    })
                    .on_drag(
                        TableColumnDrag {
                            table_start: table_range.start,
                            column,
                        },
                        {
                            let weak = editor.clone();
                            let drag_table_range = table_range.clone();
                            move |_, _, _, cx| {
                                record_drag_source(
                                    &weak,
                                    &drag_table_range,
                                    TableUnit::Column(column),
                                    cx,
                                );
                                cx.new(|_| EmptyDragPreview)
                            }
                        },
                    )
            }),
        ));
        let row_handle = |data_row: Option<usize>| {
            let container = div().w(handle_width).py_1().pr(gpui::px(4.)).flex();
            match data_row {
                None => container.into_any_element(),
                Some(row_index) => {
                    let selected = selected_unit == Some(TableUnit::Row(row_index));
                    container
                        .id(("mdlp-row-handle", row_index))
                        .debug_selector(|| format!("mdlp-row-handle-{row_index}"))
                        .cursor_pointer()
                        .child(handle_pill(selected).w(gpui::px(4.)).h_full())
                        .on_mouse_down(MouseButton::Left, record_press.clone())
                        .on_mouse_up(MouseButton::Left, select_unit(TableUnit::Row(row_index)))
                        .on_drag(
                            TableRowDrag {
                                table_start: table_range.start,
                                row: row_index,
                            },
                            {
                                let weak = editor.clone();
                                let drag_table_range = table_range.clone();
                                move |_, _, _, cx| {
                                    record_drag_source(
                                        &weak,
                                        &drag_table_range,
                                        TableUnit::Row(row_index),
                                        cx,
                                    );
                                    cx.new(|_| EmptyDragPreview)
                                }
                            },
                        )
                        .into_any_element()
                }
            }
        };
        let rows_len = structure.rows.len();
        let row_track_drag = |data_row: Option<usize>| {
            let weak = editor.clone();
            let row_table_range = table_range.clone();
            move |event: &gpui::DragMoveEvent<TableRowDrag>, _: &mut Window, cx: &mut App| {
                if !event.bounds.contains(&event.event.position) {
                    return;
                }
                if event.drag(cx).table_start != row_table_range.start {
                    return;
                }
                // Rows can only land below the header, so the header always
                // targets boundary 0; data rows use pointer-side precision.
                let boundary = match data_row {
                    None => 0,
                    Some(row) => {
                        let after = event.event.position.y > event.bounds.center().y;
                        row + usize::from(after)
                    }
                };
                set_drop_boundary(&weak, &row_table_range, TableBoundary::Row(boundary), cx);
            }
        };
        // Boundary b sits above data row b; b == 0 is the header's bottom
        // edge and b == rows_len the last row's bottom edge. `Some(true)`
        // draws at the container's bottom, `Some(false)` at its top.
        let row_insertion = |data_row: Option<usize>| {
            let boundary = match (drag_source_unit, drop_boundary) {
                (Some(TableUnit::Row(_)), Some(TableBoundary::Row(boundary))) => boundary,
                _ => return None,
            };
            match data_row {
                None => (boundary == 0).then_some(true),
                Some(row) => {
                    if boundary == row && row > 0 {
                        Some(false)
                    } else if boundary == rows_len && row + 1 == rows_len {
                        Some(true)
                    } else {
                        None
                    }
                }
            }
        };
        let accent = colors.border_focused;
        let header_row = h_flex()
            .items_stretch()
            .when_some(row_insertion(None), |this, after| {
                let bar = div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .h(gpui::px(3.))
                    .bg(accent);
                this.relative().child(if after {
                    bar.bottom(gpui::px(-2.))
                } else {
                    bar.top(gpui::px(-2.))
                })
            })
            .on_drag_move::<TableRowDrag>(row_track_drag(None))
            .child(row_handle(None))
            .child(
                h_flex()
                    .items_stretch()
                    .children(header_markdown.iter().enumerate().map(|(column, pieces)| {
                        let empty = Range {
                            start: Anchor::Min,
                            end: Anchor::Min,
                        };
                        let range = structure.header.get(column).unwrap_or(&empty);
                        render_cell(range, pieces, column, None)
                    })),
            )
            .into_any_element();
        let rows =
            rows_markdown
                .iter()
                .enumerate()
                .map(|(row_index, row_markdown)| {
                    h_flex()
                        .items_stretch()
                        .when_some(row_insertion(Some(row_index)), |this, after| {
                            let bar = div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .h(gpui::px(3.))
                                .bg(accent);
                            this.relative().child(if after {
                                bar.bottom(gpui::px(-2.))
                            } else {
                                bar.top(gpui::px(-2.))
                            })
                        })
                        .on_drag_move::<TableRowDrag>(row_track_drag(Some(row_index)))
                        .child(row_handle(Some(row_index)))
                        .child(h_flex().items_stretch().children(
                            row_markdown.iter().enumerate().map(|(column, pieces)| {
                                let empty = Range {
                                    start: Anchor::Min,
                                    end: Anchor::Min,
                                };
                                let range = structure
                                    .rows
                                    .get(row_index)
                                    .and_then(|row| row.get(column))
                                    .unwrap_or(&empty);
                                render_cell(range, pieces, column, Some(row_index))
                            }),
                        ))
                        .into_any_element()
                })
                .collect();
        let edited_row =
            resolved
                .as_ref()
                .zip(active_range.as_ref())
                .and_then(|(snapshot, active)| {
                    structure.rows.iter().position(|row| {
                        row.iter().any(|cell| {
                            cell.start.to_offset(snapshot).0 == active.start
                                && cell.end.to_offset(snapshot).0 == active.end
                        })
                    })
                });
        let viewport = Rc::new(std::cell::Cell::new(None));
        let grid = grid.child(TableRows {
            header: header_row,
            rows,
            edited_row,
            width: grid_width,
            background: colors.editor_background,
            viewport: viewport.clone(),
        });

        let add_column_editor = editor.clone();
        let add_column_range = table_range.clone();
        let add_row_editor = editor.clone();
        let add_row_range = table_range.clone();
        let reveal_source_editor = editor.clone();
        let reveal_source_range = table_range.clone();

        let unit_button =
            |id: &'static str,
             icon: IconName,
             action: Option<(TableStructuralChange, Option<TableUnit>)>| {
                let weak = editor.clone();
                let action_range = table_range.clone();
                let enabled = action.is_some();
                div()
                    .id(id)
                    .px_1()
                    .py_0p5()
                    .rounded_sm()
                    .child(Icon::new(icon).size(IconSize::XSmall).color(if enabled {
                        Color::Muted
                    } else {
                        Color::Disabled
                    }))
                    .when_some(action, move |this, (change, new_unit)| {
                        this.cursor_pointer()
                            .hover(|this| this.bg(colors.element_hover))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                weak.update(cx, |editor, cx| {
                                    apply_table_structural_change(
                                        editor,
                                        &action_range,
                                        change,
                                        cx,
                                    );
                                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                                        addon.selected_table_unit =
                                            new_unit.map(|unit| TableUnitSelection {
                                                table_range: action_range.clone(),
                                                unit,
                                            });
                                    }
                                    cx.notify();
                                })
                                .log_err();
                            })
                    })
            };
        let controls = selected_unit.map(|unit| {
            let rows_len = structure.rows.len();
            let columns_len = structure.header.len();
            let delete = match unit {
                TableUnit::Row(row) => {
                    (row < rows_len).then_some((TableStructuralChange::DeleteRow(row), None))
                }
                TableUnit::Column(column) => (columns_len > 1 && column < columns_len)
                    .then_some((TableStructuralChange::DeleteColumn(column), None)),
            };
            h_flex().gap_1().pb_1().pl(handle_width).child(unit_button(
                "mdlp-unit-delete",
                IconName::Trash,
                delete,
            ))
        });

        let apply_boundary_drop = |weak: WeakEntity<Editor>,
                                   container_table_range: Range<Anchor>,
                                   from_unit: TableUnit| {
            move |cx: &mut App| {
                weak.update(cx, |editor, cx| {
                    let Some(boundary) = editor
                        .addon::<LivePreviewAddon>()
                        .and_then(|addon| addon.drop_boundary.as_ref())
                        .filter(|(range, _)| range.start == container_table_range.start)
                        .map(|(_, boundary)| *boundary)
                    else {
                        return;
                    };
                    // Boundary b means "insert before index b". Removing the
                    // source first shifts later indices down by one; the two
                    // boundaries flanking the source are no-ops.
                    let move_to = |from: usize, boundary: usize| {
                        if boundary == from || boundary == from + 1 {
                            None
                        } else if boundary > from {
                            Some(boundary - 1)
                        } else {
                            Some(boundary)
                        }
                    };
                    let (change, unit) = match (from_unit, boundary) {
                        (TableUnit::Row(from), TableBoundary::Row(boundary)) => {
                            match move_to(from, boundary) {
                                Some(to) => (
                                    TableStructuralChange::MoveRow { from, to },
                                    TableUnit::Row(to),
                                ),
                                None => return,
                            }
                        }
                        (TableUnit::Column(from), TableBoundary::Column(boundary)) => {
                            match move_to(from, boundary) {
                                Some(to) => (
                                    TableStructuralChange::MoveColumn { from, to },
                                    TableUnit::Column(to),
                                ),
                                None => return,
                            }
                        }
                        _ => return,
                    };
                    apply_table_structural_change(editor, &container_table_range, change, cx);
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        addon.drag_source = None;
                        addon.drop_boundary = None;
                        addon.selected_table_unit = Some(TableUnitSelection {
                            table_range: container_table_range.clone(),
                            unit,
                        });
                    }
                    cx.notify();
                })
                .log_err();
            }
        };
        let container_row_drop = {
            let weak = editor.clone();
            let container_table_range = table_range.clone();
            move |drag: &TableRowDrag, _: &mut Window, cx: &mut App| {
                if drag.table_start != container_table_range.start {
                    return;
                }
                apply_boundary_drop(
                    weak.clone(),
                    container_table_range.clone(),
                    TableUnit::Row(drag.row),
                )(cx);
            }
        };
        let container_column_drop = {
            let weak = editor.clone();
            let container_table_range = table_range.clone();
            move |drag: &TableColumnDrag, _: &mut Window, cx: &mut App| {
                if drag.table_start != container_table_range.start {
                    return;
                }
                apply_boundary_drop(
                    weak.clone(),
                    container_table_range.clone(),
                    TableUnit::Column(drag.column),
                )(cx);
            }
        };

        div()
            .pl(gutter_width)
            .w(max_width)
            // Flex, not block: the table column should take its content
            // width so the add-row strip and controls hug the grid.
            .flex()
            .relative()
            .group("mdlp-table")
            // First, so the table's rows can read the viewport it records.
            .child(record_table_viewport(viewport, covered_top.clone()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .capture_any_mouse_up({
                let weak = editor.clone();
                move |_, _, cx| clear_cell_press(&weak, cx)
            })
            .on_mouse_up_out(MouseButton::Left, {
                let weak = editor.clone();
                move |_, _, cx| clear_cell_press(&weak, cx)
            })
            .on_drop::<TableRowDrag>(container_row_drop)
            .on_drop::<TableColumnDrag>(container_column_drop)
            .child(
                v_flex()
                    .children(controls)
                    .child(
                        h_flex()
                            .items_stretch()
                            .child(
                                div()
                                    .id(ElementId::from(block_cx.block_id))
                                    .debug_selector(|| "mdlp-table-scroll".into())
                                    .max_w(grid_max_width)
                                    .overflow_x_scroll()
                                    // Without this, GPUI turns a vertical wheel
                                    // delta into horizontal scrolling because the
                                    // container has no vertical overflow, so
                                    // scrolling the document past a wide table
                                    // swept the table sideways (#137).
                                    .restrict_scroll_to_axis()
                                    .child(grid),
                            )
                            .child(
                                v_flex()
                                    .w(gpui::px(22.))
                                    .child(
                                        // Reveal the table's markdown source.
                                        div()
                                            .id("mdlp-table-source")
                                            .h(gpui::px(22.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .text_color(colors.text_muted)
                                            .opacity(0.)
                                            .group_hover("mdlp-table", |this| this.opacity(0.7))
                                            .hover(|this| this.opacity(1.))
                                            .child(
                                                Icon::new(IconName::Code)
                                                    .size(IconSize::XSmall)
                                                    .color(Color::Muted),
                                            )
                                            .tooltip(ui::Tooltip::text("Edit table source"))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    reveal_source_editor
                                                        .update(cx, |editor, cx| {
                                                            if let Some(addon) = editor
                                                                .addon_mut::<LivePreviewAddon>(
                                                            ) {
                                                                addon.source_revealed = Some(
                                                                    reveal_source_range.clone(),
                                                                );
                                                            }
                                                            let snapshot = editor
                                                                .buffer()
                                                                .read(cx)
                                                                .snapshot(cx);
                                                            let offset = reveal_source_range
                                                                .start
                                                                .to_offset(&snapshot);
                                                            editor.change_selections(
                                                                Default::default(),
                                                                window,
                                                                cx,
                                                                |selections| {
                                                                    selections.select_ranges([
                                                                        offset..offset,
                                                                    ]);
                                                                },
                                                            );
                                                        })
                                                        .log_err();
                                                },
                                            ),
                                    )
                                    .child(
                                        // Add column to the right.
                                        div()
                                            .id("mdlp-add-column")
                                            .flex_grow(1.)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .text_color(colors.text_muted)
                                            .opacity(0.)
                                            .group_hover("mdlp-table", |this| this.opacity(0.7))
                                            .hover(|this| this.opacity(1.))
                                            .child("+")
                                            .tooltip(ui::Tooltip::text("Add column to the right"))
                                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                cx.stop_propagation();
                                                add_column_editor
                                                    .update(cx, |editor, cx| {
                                                        apply_table_structural_change(
                                                            editor,
                                                            &add_column_range,
                                                            TableStructuralChange::AddColumn,
                                                            cx,
                                                        );
                                                    })
                                                    .log_err();
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        // Add row below.
                        div()
                            .id("mdlp-add-row")
                            .h(gpui::px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(colors.text_muted)
                            .opacity(0.)
                            .group_hover("mdlp-table", |this| this.opacity(0.7))
                            .hover(|this| this.opacity(1.))
                            .child("+")
                            .tooltip(ui::Tooltip::text("Add row below"))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                add_row_editor
                                    .update(cx, |editor, cx| {
                                        apply_table_structural_change(
                                            editor,
                                            &add_row_range,
                                            TableStructuralChange::AddRow,
                                            cx,
                                        );
                                    })
                                    .log_err();
                            }),
                    ),
            )
            .into_any_element()
    })
}

/// Drag payload for the image resize handle; renders no preview.
struct ImageResizeDrag {
    range: Range<Anchor>,
    content_left_offset: gpui::Pixels,
}

/// Drag payload for moving an image to another line. Carries the marker range
/// of the image being moved, which is its whole line — `push_block_rows`
/// anchors block markers to full lines, and an image only becomes a block
/// widget when it is alone on its line.
struct ImageMoveDrag {
    range: Range<Anchor>,
}

/// Type tag scoping the row highlight that marks where a dragged image will
/// land, so clearing it cannot disturb any other row highlight.
struct ImageDropTarget;

struct EmptyDragPreview;

impl gpui::Render for EmptyDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The chip that trails the pointer while an image is being dragged,
/// Obsidian-style: a comfortable distance below-right of the mouse, with the
/// drop cursor and tinted line marking where the image will land.
///
/// gpui paints the drag element at `pointer - grab_offset` and ignores
/// margins on its root, so the chip is placed with an absolutely-positioned
/// child offset by `grab_offset` plus the trailing distance, which puts it at
/// a fixed offset from the live pointer.
struct ImageDragPreview {
    name: SharedString,
    grab_offset: gpui::Point<gpui::Pixels>,
}

impl gpui::Render for ImageDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        div().size_0().child(
            div()
                .absolute()
                .left(self.grab_offset.x + px(16.))
                // Vertically centered on the pointer: half the chip's height.
                .top(self.grab_offset.y - px(13.))
                .occlude()
                .child(
                    h_flex()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.elevated_surface_background)
                        .shadow_md()
                        .child(
                            Icon::new(IconName::Image)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(Label::new(self.name.clone()).size(LabelSize::Small)),
                ),
        )
    }
}

/// Rewrites (or inserts) Obsidian's `|width` suffix in an image's alt text.
fn with_image_width(image_markdown: &str, width: u32) -> Option<String> {
    let alt_start = image_markdown.find("![")? + 2;
    let alt_end = alt_start + image_markdown.get(alt_start..)?.find(']')?;
    let alt = image_markdown.get(alt_start..alt_end)?;
    let base_alt = alt.rsplit_once('|').map_or(alt, |(base, suffix)| {
        if suffix.chars().all(|c| c.is_ascii_digit() || c == 'x') && !suffix.is_empty() {
            base
        } else {
            alt
        }
    });
    Some(format!(
        "{}{}|{}{}",
        &image_markdown[..alt_start],
        base_alt,
        width,
        &image_markdown[alt_end..]
    ))
}

/// An Obsidian-style image widget: click to select, showing a border, a
/// corner drag handle that resizes by rewriting `|width` into the source,
/// and a code button that reveals the raw markdown.
fn render_image_block(
    markdown: Entity<Markdown>,
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    base_directory: Option<PathBuf>,
    indent_columns: u32,
    display_width: Option<f32>,
    destination: Option<String>,
    alt: SharedString,
    image_cache: Entity<RetainAllImageCache>,
) -> RenderBlock {
    Arc::new(move |block_cx| {
        let mut style = block_markdown_style(block_cx.window, block_cx.app);
        // Suppress the paragraph's trailing margin so the selection border
        // hugs the image instead of leaving a gap beneath it.
        style.height_is_multiple_of_line_height = true;
        let start = range.start;
        let base_directory = base_directory.clone();
        let image_cache = image_cache.clone();
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        let max_width = block_cx.max_width;
        let accent = block_cx.app.theme().colors().text_accent;
        let surface = block_cx.app.theme().colors().elevated_surface_background;

        // Images render at their explicit width, or capped at two thirds of
        // the pane so screenshots do not dominate the note.
        let content_width = display_width
            .map(|width| gpui::px(width).min(max_width))
            .map(gpui::Length::from);

        let selected = editor
            .upgrade()
            .map(|editor_entity| {
                let editor_ref = editor_entity.read(block_cx.app);
                let snapshot = editor_ref
                    .buffer()
                    .read(block_cx.app)
                    .snapshot(block_cx.app);
                editor_ref
                    .addon::<LivePreviewAddon>()
                    .and_then(|addon| addon.selected_image.as_ref())
                    .is_some_and(|selection| {
                        selection.start.to_offset(&snapshot) == range.start.to_offset(&snapshot)
                            && selection.end.to_offset(&snapshot) == range.end.to_offset(&snapshot)
                    })
            })
            .unwrap_or(false);

        let select_editor = editor.clone();
        let select_range = range.clone();
        let reveal_editor = editor.clone();
        let reveal_range = range.clone();
        let drag_editor = editor.clone();
        let drag_range = range.clone();
        let move_editor = editor.clone();
        let move_drag_range = range.clone();
        let menu_editor = editor.clone();
        let menu_range = range.clone();
        let menu_destination = destination.clone();
        let menu_base_directory = base_directory.clone();

        // A direct image element lets the selection border hug the image
        // exactly; reference-style images (no inline destination) fall back
        // to the markdown renderer.
        let resolved = destination.as_deref().and_then(|destination| {
            resolve_image_source(destination, base_directory.as_deref(), &image_cache)
        });
        let muted = block_cx.app.theme().colors().text_muted;
        let preview_name: SharedString = destination
            .as_deref()
            .and_then(|destination| {
                Path::new(destination)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .map(SharedString::from)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if alt.is_empty() {
                    SharedString::from("image")
                } else {
                    alt.clone()
                }
            });
        let move_range = range.clone();
        let image_content: gpui::AnyElement = match (&destination, resolved) {
            (Some(_), Some(source)) => {
                let fallback_alt = alt.clone();
                gpui::img(source)
                    .id(("mdlp-image", f32::from(max_width) as u64))
                    .max_w_full()
                    .rounded_sm()
                    // The explicit width goes on the image itself, as an
                    // absolute length, and the bordered container shrink-wraps
                    // it. Sizing the container and giving the image `w_full()`
                    // instead hits a gpui quirk: a percentage-width image with
                    // auto height lays out at the file's natural height, not
                    // the aspect-scaled one, so a widget stretched past the
                    // file's natural width overflowed its container. Pinned by
                    // `test_an_absolute_width_image_keeps_its_aspect_ratio`.
                    .when_some(content_width, |this, width| this.w(width))
                    .with_fallback(move || {
                        div()
                            .text_color(muted)
                            .child(fallback_alt.clone())
                            .into_any_element()
                    })
                    .into_any_element()
            }
            (Some(_), None) => div()
                .text_color(muted)
                .child(alt.clone())
                .into_any_element(),
            (None, _) => MarkdownElement::new(markdown.clone(), style)
                .image_resolver(move |destination, _cx| {
                    resolve_image_source(destination, base_directory.as_deref(), &image_cache)
                })
                .into_any_element(),
        };

        let mut content = div()
            // `on_drag` is a stateful-element API, and the id must be unique
            // per block: `Block::Custom` renders this closure with no id scope
            // of its own, so a shared static id here would make every image
            // block share one element-state entry — including the pending
            // mouse-down that arms a drag, letting a different image's
            // listener claim the gesture and drag the wrong image.
            .id(block_cx.block_id)
            // A no-op outside test builds.
            .debug_selector(|| {
                format!(
                    "MDLP-IMAGE-{}",
                    destination.as_deref().unwrap_or(alt.as_ref())
                )
            })
            .relative()
            .border_2()
            .rounded_sm()
            .map(|this| {
                if selected {
                    this.border_color(accent)
                } else {
                    this.border_color(gpui::transparent_black())
                }
            })
            .when(content_width.is_none(), |this| this.max_w(max_width * 0.66))
            .child(image_content)
            .on_drag(
                ImageMoveDrag { range: move_range },
                move |_, grab_offset, _, cx| {
                    cx.new(|_| ImageDragPreview {
                        name: preview_name.clone(),
                        grab_offset,
                    })
                },
            );

        if selected {
            content = content
                .child(
                    // Reveal-source button, top right.
                    div().absolute().top_1().right_1().child(
                        IconButton::new("mdlp-show-source", IconName::Code)
                            .style(ButtonStyle::Filled)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                reveal_editor
                                    .update(cx, |editor, cx| {
                                        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>()
                                        {
                                            addon.source_revealed = Some(reveal_range.clone());
                                        }
                                        let snapshot = editor.buffer().read(cx).snapshot(cx);
                                        let offset = start.to_offset(&snapshot);
                                        editor.change_selections(
                                            Default::default(),
                                            window,
                                            cx,
                                            |selections| {
                                                selections.select_ranges([offset..offset]);
                                            },
                                        );
                                    })
                                    .log_err();
                            }),
                    ),
                )
                .child(
                    // Resize handle, bottom right.
                    div()
                        .id("mdlp-resize-handle")
                        .absolute()
                        .bottom_neg_1()
                        .right_neg_1()
                        .size_3()
                        .rounded_full()
                        .border_2()
                        .border_color(accent)
                        .bg(surface)
                        .cursor_col_resize()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_drag(
                            ImageResizeDrag {
                                range: drag_range,
                                content_left_offset: gutter_width,
                            },
                            |_, _, _, cx| cx.new(|_| EmptyDragPreview),
                        ),
                );
        }

        div()
            .pl(gutter_width)
            .w(max_width)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                cx.stop_propagation();
                select_editor
                    .update(cx, |editor, cx| {
                        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                            addon.selected_image = Some(select_range.clone());
                        }
                        cx.notify();
                    })
                    .log_err();
            })
            // The editor's own right-click menu acts on the markdown buffer,
            // so its "Reveal in Finder" would open the note's folder, not the
            // image's. Stopping propagation here keeps that menu from
            // deploying and replaces it with one that targets the image file.
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                let image_path = menu_destination.as_deref().and_then(|destination| {
                    local_image_path(destination, menu_base_directory.as_deref())
                });
                let range = menu_range.clone();
                menu_editor
                    .update(cx, |editor, cx| {
                        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                            addon.selected_image = Some(range);
                        }
                        let menu =
                            image_context_menu(image_path, editor.project().cloned(), window, cx);
                        editor.deploy_mouse_context_menu(event.position, menu, window, cx);
                        cx.notify();
                    })
                    .log_err();
            })
            .on_drag_move::<ImageResizeDrag>(move |event, _window, cx| {
                let drag = event.drag(cx);
                let width =
                    (event.event.position.x - event.bounds.left() - drag.content_left_offset)
                        .max(gpui::px(64.));
                let width = (f32::from(width) / 4.).round() * 4.;
                let drag_range = drag.range.clone();
                drag_editor
                    .update(cx, |editor, cx| {
                        resize_image_to_width(editor, &drag_range, width as u32, cx);
                    })
                    .log_err();
            })
            // `on_drag_move` fires for every pointer move while the drag is
            // live, not just those over this block, which is what lets one
            // image widget follow the pointer across the whole document. Every
            // image block hears every move, so each only handles its own.
            .on_drag_move::<ImageMoveDrag>({
                let editor = move_editor.clone();
                let range = move_drag_range;
                move |event, window, cx| {
                    if event.drag(cx).range != range {
                        return;
                    }
                    let position = event.event.position;
                    editor
                        .update(cx, |editor, cx| {
                            let boundary = editor
                                .buffer_row_boundary_at_position(position)
                                .map(|row| row.0);
                            track_image_drop_target(editor, &range, boundary, window, cx);
                        })
                        .log_err();
                }
            })
            // The drop can land anywhere, so it is caught on mouse up rather
            // than through `on_drop`, which only fires over this block.
            .on_mouse_up(MouseButton::Left, {
                let editor = move_editor.clone();
                move |_, _window, cx| {
                    let dropped = cx.has_active_drag();
                    editor
                        .update(cx, |editor, cx| finish_image_move(editor, dropped, cx))
                        .log_err();
                }
            })
            .on_mouse_up_out(MouseButton::Left, {
                let editor = move_editor;
                move |_, _window, cx| {
                    let dropped = cx.has_active_drag();
                    editor
                        .update(cx, |editor, cx| finish_image_move(editor, dropped, cx))
                        .log_err();
                }
            })
            // `flex()` is load-bearing: gpui's `div()` is `display: block`, so a
            // block child fills its parent's width and the bordered container
            // would stretch to its own `max_w` cap — leaving the selection
            // border, the `</>` button and the resize handle floating out to the
            // right of any image narrower than that cap. As a flex item it
            // shrink-wraps the image instead. Pinned by
            // `test_a_block_child_fills_its_parent_but_a_flex_child_hugs`.
            .child(div().flex().max_w(max_width).child(content))
            .into_any_element()
    })
}

/// Writes `|width` into the image markdown at `range`, throttled to actual
/// changes; the edit round-trips through the normal reparse pipeline, so the
/// widget re-renders at the new size and the whole drag undoes as one step.
fn resize_image_to_width(
    editor: &mut Editor,
    range: &Range<Anchor>,
    width: u32,
    cx: &mut Context<Editor>,
) {
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let start = range.start.to_offset(&snapshot);
    let end = range.end.to_offset(&snapshot);
    if start >= end {
        return;
    }
    let current: String = snapshot.text_for_range(start..end).collect();
    let Some(updated) = with_image_width(current.trim(), width) else {
        return;
    };
    if updated == current.trim() {
        return;
    }
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.last_resize_at = Some(std::time::Instant::now());
        // Keep the widget selected across the rewrite.
        addon.selected_image = Some(range.clone());
    }
    editor.buffer().update(cx, |multibuffer, cx| {
        multibuffer.edit([(start..end, updated)], None, cx);
    });
}

/// Records the boundary a dragged image would land at and shows it two ways:
/// the editor's own cursor moves to the drop point — a caret walking through
/// the text as the reader drags, the same feedback dragging text gives — and
/// the line the image will land above is tinted. `boundary` means "lands
/// above this row"; it is `None` when the pointer is outside the text area,
/// and may be one past the last row.
fn track_image_drop_target(
    editor: &mut Editor,
    range: &Range<Anchor>,
    boundary: Option<u32>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let unchanged = editor.addon::<LivePreviewAddon>().is_some_and(|addon| {
        addon
            .image_move
            .as_ref()
            .is_some_and(|(_, row)| *row == boundary)
    });
    if unchanged {
        return;
    }
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.image_move = Some((range.clone(), boundary));
    }
    editor.clear_row_highlights::<ImageDropTarget>();
    if let Some(boundary) = boundary {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let max_row = snapshot.max_point().row;
        let cursor = if boundary > max_row {
            snapshot.max_point()
        } else {
            Point::new(boundary, 0)
        };
        let cursor = snapshot.point_to_offset(cursor);
        let row = boundary.min(max_row);
        let start = snapshot.anchor_before(Point::new(row, 0));
        let end = snapshot.anchor_after(Point::new(row, snapshot.line_len(MultiBufferRow(row))));
        editor.highlight_rows::<ImageDropTarget>(
            start..end,
            |cx| {
                let mut color = cx.theme().colors().text_accent;
                color.a = 0.2;
                color
            },
            RowHighlightOptions {
                autoscroll: false,
                include_gutter: true,
            },
            cx,
        );
        editor.change_selections(
            editor::SelectionEffects::default().nav_history(false),
            window,
            cx,
            |selections| {
                selections.select_ranges([cursor..cursor]);
            },
        );
    }
    cx.notify();
}

/// Completes an image move: drops the image on the row the pointer last
/// indicated, and clears the drag's highlight either way. Runs on every mouse
/// up, so it must be a no-op when no image is being dragged. `dropped` is
/// false when the gesture ended without a live drag — the pointer was released
/// after Escape cancelled it — and the tracked position is then only cleared,
/// never acted on.
fn finish_image_move(editor: &mut Editor, dropped: bool, cx: &mut Context<Editor>) {
    let Some((range, target_row)) = editor
        .addon_mut::<LivePreviewAddon>()
        .and_then(|addon| addon.image_move.take())
    else {
        return;
    };
    editor.clear_row_highlights::<ImageDropTarget>();
    if let Some(target_row) = target_row
        && dropped
    {
        move_image_to_row(editor, &range, target_row, cx);
    }
    cx.notify();
}

/// Moves an image's whole line so it lands above `target_row`, as one undo
/// step; `target_row` may be one past the last row, meaning the end of the
/// document. Moving the line rather than the image span is safe because an
/// image only becomes a block widget when it is alone on its line.
///
/// Blank lines are adjusted around both ends so the image stays a block of its
/// own: dropped against a paragraph it would otherwise join that paragraph, and
/// lifted out from between two blank lines it would otherwise leave a widening
/// gap behind.
fn move_image_to_row(
    editor: &mut Editor,
    range: &Range<Anchor>,
    target_row: u32,
    cx: &mut Context<Editor>,
) {
    if editor.read_only(cx) {
        return;
    }
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let row = range.start.to_point(&snapshot).row;
    let max_row = snapshot.max_point().row;
    let target_row = target_row.min(max_row + 1);
    // Landing above its own line, or above the line under it, leaves the image
    // exactly where it already is.
    if target_row == row || target_row == row + 1 {
        return;
    }

    let line = |row: u32| -> String {
        let start = Point::new(row, 0);
        let end = Point::new(row, snapshot.line_len(MultiBufferRow(row)));
        snapshot.text_for_range(start..end).collect()
    };
    let is_blank = |row: u32| line(row).trim().is_empty();
    let line_text = line(row);

    // The line's own newline travels with it, or the one in front of it when
    // the image is the last line in the buffer.
    let cut = if row < max_row {
        // An image sitting alone between two blank lines takes one of them
        // with it, so repeated moves do not widen the gap it leaves behind.
        let stranded_blank = row > 0 && row + 1 < max_row && is_blank(row - 1) && is_blank(row + 1);
        let cut_end_row = if stranded_blank { row + 2 } else { row + 1 };
        Point::new(row, 0)..Point::new(cut_end_row, 0)
    } else if row > 0 {
        Point::new(row - 1, snapshot.line_len(MultiBufferRow(row - 1)))
            ..Point::new(row, snapshot.line_len(MultiBufferRow(row)))
    } else {
        Point::new(row, 0)..Point::new(row, snapshot.line_len(MultiBufferRow(row)))
    };

    let (insert_at, insert_text, prefix_len) = if target_row > max_row {
        let prefix = if is_blank(max_row) { "\n" } else { "\n\n" };
        (
            snapshot.max_point(),
            format!("{prefix}{line_text}"),
            prefix.len(),
        )
    } else {
        let prefix = if target_row > 0 && !is_blank(target_row - 1) {
            "\n"
        } else {
            ""
        };
        let suffix = if is_blank(target_row) { "" } else { "\n" };
        (
            Point::new(target_row, 0),
            format!("{prefix}{line_text}\n{suffix}"),
            prefix.len(),
        )
    };

    let cut = snapshot.point_to_offset(cut.start)..snapshot.point_to_offset(cut.end);
    let insert_at = snapshot.point_to_offset(insert_at);
    // Where the image ends up, in the edited buffer: the insertion point, past
    // any blank line added in front of it, less whatever the cut removed from
    // above it.
    let landed_offset = if cut.end <= insert_at {
        insert_at + prefix_len - (cut.end - cut.start)
    } else {
        insert_at + prefix_len
    };
    let mut edits = vec![(cut, String::new()), (insert_at..insert_at, insert_text)];
    edits.sort_by_key(|(range, _)| range.start);

    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        // The edit refreshes selections, which would otherwise deselect the
        // widget the reader just dropped.
        addon.last_resize_at = Some(std::time::Instant::now());
    }
    editor.buffer().update(cx, |multibuffer, cx| {
        multibuffer.edit(edits, None, cx);
    });

    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let landed_row = landed_offset.to_point(&snapshot).row;
    let start = snapshot.anchor_before(Point::new(landed_row, 0));
    let end = snapshot.anchor_after(Point::new(
        landed_row,
        snapshot.line_len(MultiBufferRow(landed_row)),
    ));
    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
        addon.selected_image = Some(start..end);
    }
}

fn render_references_block(
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    heading: String,
    items: Vec<(SharedString, SharedString)>,
    note: Option<ReferencesNote>,
    indent_columns: u32,
) -> RenderBlock {
    let heading = SharedString::from(heading);
    Arc::new(move |block_cx| {
        let editor = editor.clone();
        let start = range.start;
        let note = note.clone();
        let text_color = block_cx.app.theme().colors().text;
        let link_color = block_cx.app.theme().colors().text_accent;
        let warning_color = block_cx.app.theme().status().warning;
        let entry_gap = theme_settings::ThemeSettings::get_global(block_cx.app)
            .buffer_font_size(block_cx.app)
            * 1.2;
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        // `max_width` includes the editor's horizontal scroll range (see the
        // table block), so text wrapped to it runs past the viewport. Wrap
        // to the visible width instead.
        let visible_width = editor
            .upgrade()
            .and_then(|entity| {
                entity
                    .read(block_cx.app)
                    .last_bounds()
                    .map(|bounds| bounds.size.width)
            })
            .unwrap_or(block_cx.max_width);
        let text_width = (visible_width - gutter_width - block_cx.margins.right - gpui::px(38.))
            .max(gpui::px(200.));
        div()
            .pl(gutter_width)
            .w(block_cx.max_width)
            .flex()
            .flex_col()
            .cursor_pointer()
            .text_color(text_color)
            .on_mouse_down(
                MouseButton::Left,
                reveal_source_on_mouse_down(editor, start),
            )
            .child(
                div()
                    .w(text_width)
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .pb_2()
                    .child(heading.clone()),
            )
            // Entries wrap at the body's line height and sit Typst's
            // paragraph spacing (1.2em) apart: enough that the next work
            // starts visibly after a long author list, less than the blank
            // line between body paragraphs.
            .children(items.iter().enumerate().map(|(index, (_, text))| {
                div()
                    .w(text_width)
                    .line_height(block_cx.line_height)
                    .when(index + 1 < items.len(), |this| this.pb(entry_gap))
                    .child(text.clone())
            }))
            .when_some(note, |this, note| {
                let url = note.url.clone();
                this.child(
                    div()
                        .w(text_width)
                        .pt_1()
                        .flex()
                        .flex_col()
                        .items_start()
                        .text_color(warning_color)
                        .child(note.text)
                        .child(
                            div()
                                .id("mdlp-references-note-link")
                                .cursor_pointer()
                                .text_color(link_color)
                                .underline()
                                .child(note.link_label)
                                // The block above reveals the heading's source
                                // on mouse down; the link must not.
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        ),
                )
            })
            .into_any_element()
    })
}

fn render_rule_block(
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    indent_columns: u32,
) -> RenderBlock {
    Arc::new(move |block_cx| {
        let editor = editor.clone();
        let start = range.start;
        let border_color = block_cx.app.theme().colors().border;
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        div()
            .pl(gutter_width)
            .w(block_cx.max_width)
            .h(block_cx.line_height)
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                reveal_source_on_mouse_down(editor, start),
            )
            .child(div().flex_1().h(gpui::px(2.)).bg(border_color))
            .into_any_element()
    })
}

/// Opens a link clicked in markdown that a block widget renders: a table
/// cell, a callout body, or an embedded note. `source_note` is the absolute
/// path of the note that markdown came from when it is not the editor's own,
/// as for an embed, so its relative links resolve where its author wrote them.
fn open_rendered_link(
    editor: &WeakEntity<Editor>,
    destination: &str,
    source_note: Option<&Path>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(target) = destination.strip_prefix(RENDERED_WIKILINK_SCHEME) {
        open_wikilink(editor, target, window, cx);
        return;
    }
    let Some(source_note) = source_note else {
        open_markdown_link(editor, destination, window, cx);
        return;
    };
    // `[text](#heading)` in an embed names a heading of the embedded note,
    // not of the note embedding it.
    let destination = destination.trim();
    let destination = match (destination.starts_with('#'), source_note.file_name()) {
        (true, Some(file_name)) => format!(
            "{}{destination}",
            urlencoding::encode(&file_name.to_string_lossy())
        ),
        _ => destination.to_string(),
    };
    open_markdown_link_from(
        editor,
        &destination,
        source_note.parent().map(Path::to_path_buf),
        window,
        cx,
    );
}

fn open_link(
    editor: &WeakEntity<Editor>,
    destination: &LinkDestination,
    window: &mut Window,
    cx: &mut App,
) {
    match destination {
        LinkDestination::Wikilink(target) => open_wikilink(editor, target, window, cx),
        LinkDestination::Markdown(destination) => {
            open_markdown_link(editor, destination, window, cx)
        }
    }
}

/// Opens a markdown link's destination: a URL goes to the browser, anything
/// else is a file path relative to the note (absolute paths are taken as
/// they are), opened in the workspace. A `#fragment` on a file puts the
/// cursor on the heading it names. A path with no file behind it is reported
/// in a toast rather than silently doing nothing.
fn open_markdown_link(
    editor: &WeakEntity<Editor>,
    destination: &str,
    window: &mut Window,
    cx: &mut App,
) {
    open_markdown_link_from(editor, destination, None, window, cx);
}

/// `open_markdown_link`, resolving a relative path against `base_directory`
/// instead of the editor's note when one is given.
fn open_markdown_link_from(
    editor: &WeakEntity<Editor>,
    destination: &str,
    base_directory: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) {
    let destination = destination.trim();
    if destination.is_empty() {
        return;
    }
    let has_scheme = destination.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character))
    });
    if has_scheme {
        // Through the OS, a zed:// link would reach Zed itself, since Suzuri
        // registers suzuri:// instead. Both are Suzuri's own commands here.
        if destination.starts_with("zed://") || destination.starts_with("suzuri://") {
            window.dispatch_action(
                Box::new(zed_actions::OpenZedUrl {
                    url: destination.into(),
                }),
                cx,
            );
        } else {
            cx.open_url(&encode_url_spaces(destination));
        }
        return;
    }

    let (path, fragment) = match destination.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment.to_string())),
        None => (destination, None),
    };
    // Markdown links percent-encode spaces; the filesystem stores them raw.
    let decoded = urlencoding::decode(path)
        .map(|decoded| decoded.into_owned())
        .unwrap_or_else(|_| path.to_string());
    let Some((workspace, project, source_directory)) = editor
        .read_with(cx, |editor, cx| {
            let project = editor.project()?.clone();
            let source_directory = if let Some(base_directory) = base_directory {
                Some(base_directory)
            } else if project.read(cx).is_via_remote_server() {
                editor.buffer().read(cx).as_singleton().and_then(|buffer| {
                    let file = buffer.read(cx).file()?;
                    let source_path = file.file_system_abs_path(cx)?;
                    file.path_style(cx)
                        .parent(&source_path)
                        .map(Path::to_path_buf)
                })
            } else {
                buffer_base_directory(editor, cx)
            };
            Some((editor.workspace()?, project, source_directory))
        })
        .ok()
        .flatten()
    else {
        return;
    };

    if decoded.is_empty() {
        // `[text](#heading)` stays in the current note.
        if let Some(fragment) = fragment {
            editor
                .update(cx, |editor, cx| {
                    jump_to_heading(editor, &fragment, window, cx)
                })
                .log_err();
        }
        return;
    }

    let path_style = project.read(cx).path_style(cx);
    let path = Path::new(&decoded);
    let path = if path_style.is_absolute(path) {
        path.to_path_buf()
    } else {
        let Some(source_directory) = source_directory else {
            return;
        };
        path_style.join(source_directory, path)
    };
    let fs = project.read(cx).fs().clone();
    let resolve_remote = project.read(cx).is_via_remote_server().then(|| {
        project.update(cx, |project, cx| {
            project.resolve_abs_file_link(&path.to_string_lossy(), cx)
        })
    });
    window
        .spawn(cx, async move |cx| {
            let (is_file, remote_target) = if let Some(resolve_remote) = resolve_remote {
                match resolve_remote.await {
                    Ok(target) => (target.is_some(), target),
                    Err(error) => {
                        workspace.update(cx, |workspace, cx| {
                            workspace.show_error(
                                format!(
                                    "Could not resolve file link at “{}”. {error:#}",
                                    path.display()
                                ),
                                cx,
                            );
                        });
                        return Err(error);
                    }
                }
            } else {
                (fs.is_file(&path).await, None)
            };
            if !is_file {
                workspace.update(cx, |workspace, cx| {
                    workspace.show_toast(
                        workspace::Toast::new(
                            workspace::notifications::NotificationId::Named(
                                "markdown-live-preview-link".into(),
                            ),
                            format!("No file at \u{201c}{}\u{201d}.", path.display()),
                        )
                        .autohide(),
                        cx,
                    );
                });
                return anyhow::Ok(());
            }
            let open = workspace.update_in(cx, |workspace, window, cx| {
                if let Some(target) = remote_target {
                    return workspace.open_resolved_path(target, window, cx);
                }
                // A file inside the project opens as one of its own; anything
                // else is opened by absolute path, which the workspace adds
                // as a single-file worktree.
                match project.read(cx).find_project_path(&path, cx) {
                    Some(project_path) => workspace.open_path(project_path, None, true, window, cx),
                    None => workspace.open_abs_path(
                        path.clone(),
                        workspace::OpenOptions::default(),
                        window,
                        cx,
                    ),
                }
            })?;
            let item = open.await?;
            if let Some(fragment) = fragment
                && let Some(opened) = item.downcast::<Editor>()
            {
                opened.update_in(cx, |editor, window, cx| {
                    jump_to_heading(editor, &fragment, window, cx)
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
}

/// Opens the note a wikilink names, resolved like an embed's target, and
/// puts the cursor on the heading when the link carries one
/// (`[[Note#Heading]]`). `[[#Heading]]` names a heading of the current note
/// and only moves the cursor. A name no note answers to is reported in a
/// toast rather than silently doing nothing.
fn open_wikilink(editor: &WeakEntity<Editor>, target: &str, window: &mut Window, cx: &mut App) {
    let (note, section) = match target.split_once('#') {
        Some((note, section)) => (note.trim(), Some(section.trim().to_string())),
        None => (target.trim(), None),
    };
    let Some((workspace, project, source_directory)) = editor
        .read_with(cx, |editor, cx| {
            Some((
                editor.workspace()?,
                editor.project()?.clone(),
                buffer_base_directory(editor, cx),
            ))
        })
        .ok()
        .flatten()
    else {
        return;
    };

    if note.is_empty() {
        if let Some(section) = section {
            editor
                .update(cx, |editor, cx| {
                    jump_to_heading(editor, &section, window, cx)
                })
                .log_err();
        }
        return;
    }

    let Some((path, _)) = resolve_embed_target(&project, source_directory.as_deref(), note, cx)
    else {
        workspace.update(cx, |workspace, cx| {
            workspace.show_toast(
                workspace::Toast::new(
                    workspace::notifications::NotificationId::Named(
                        "markdown-live-preview-wikilink".into(),
                    ),
                    format!("No note named \u{201c}{note}\u{201d} in this project."),
                )
                .autohide(),
                cx,
            );
        });
        return;
    };

    let open = workspace.update(cx, |workspace, cx| {
        workspace.open_path(path, None, true, window, cx)
    });
    window
        .spawn(cx, async move |cx| {
            let item = open.await?;
            if let Some(section) = section
                && let Some(opened) = item.downcast::<Editor>()
            {
                opened.update_in(cx, |editor, window, cx| {
                    jump_to_heading(editor, &section, window, cx)
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
}

/// Moves the cursor to the first heading titled `section` (case-insensitive,
/// any level), scrolling it into view. Markdown fragments usually spell the
/// heading as a slug (`#my-heading` for `# My Heading`), so a slug of the
/// title matches too. A note without that heading is left where it is.
fn jump_to_heading(
    editor: &mut Editor,
    section: &str,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let wanted = section.to_lowercase();
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let row = (0..=snapshot.max_point().row).find(|row| {
        let line: String = snapshot
            .text_for_range(
                Point::new(*row, 0)..Point::new(*row, snapshot.line_len(MultiBufferRow(*row))),
            )
            .collect();
        heading_title(&line).is_some_and(|(_, title)| {
            let title = title.to_lowercase();
            title == wanted || heading_slug(&title) == wanted
        })
    });
    if let Some(row) = row {
        let start = Point::new(row, 0);
        editor.change_selections(
            editor::SelectionEffects::scroll(editor::scroll::Autoscroll::center()),
            window,
            cx,
            |selections| selections.select_ranges([start..start]),
        );
    }
}

/// Opens the note a transclusion is showing, in the workspace the embedding
/// editor belongs to.
fn open_embedded_note(
    editor: &WeakEntity<Editor>,
    path: ProjectPath,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = editor
        .read_with(cx, |editor, _| editor.workspace())
        .ok()
        .flatten()
    else {
        return;
    };
    workspace.update(cx, |workspace, cx| {
        workspace
            .open_path(path, None, true, window, cx)
            .detach_and_log_err(cx);
    });
}

/// Renders a note transclusion as a card: a header naming the note, which
/// opens it, over the note's own markdown.
///
/// The body is loaded asynchronously, so the card also has to draw the two
/// states that are not content — still loading, and no such note — rather
/// than collapsing to nothing and leaving the reader with a blank line where
/// they wrote an embed.
#[allow(clippy::too_many_arguments)]
fn render_embed_block(
    state: EmbedState,
    label: SharedString,
    body: Option<Entity<Markdown>>,
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    base_directory: Option<PathBuf>,
    indent_columns: u32,
    image_cache: Entity<RetainAllImageCache>,
) -> RenderBlock {
    Arc::new(move |block_cx| {
        let colors = block_cx.app.theme().colors();
        let border_color = colors.border;
        let muted_color = colors.text_muted;
        let accent_color = colors.text_accent;
        let style = block_markdown_style(block_cx.window, block_cx.app);
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        let header_id = block_cx.block_id;
        let start = range.start;
        let base_directory = base_directory.clone();
        let image_cache = image_cache.clone();
        let body = body.clone();
        let open_editor = editor.clone();
        let open_path = match &state {
            EmbedState::Ready { path, .. } => Some(path.clone()),
            EmbedState::Loading | EmbedState::Missing => None,
        };
        // Accent color promises a click. A target that has not resolved has
        // nothing to open, so its header recedes instead of lying.
        let label_color = if open_path.is_some() {
            accent_color
        } else {
            muted_color
        };
        let source_click_editor = editor.clone();
        let source_range = range.clone();
        let link_editor = editor.clone();
        let source_note = match &state {
            EmbedState::Ready { absolute, .. } => Some(absolute.clone()),
            EmbedState::Loading | EmbedState::Missing => None,
        };

        div()
            .pl(gutter_width)
            .w(block_cx.max_width)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                reveal_source_on_mouse_down(editor.clone(), start),
            )
            .child(
                v_flex()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_1()
                    .border_color(border_color)
                    .rounded_md()
                    .child(
                        h_flex()
                            .id(header_id)
                            .debug_selector({
                                let label = label.clone();
                                move || format!("mdlp-embed-header-{label}")
                            })
                            .gap_1p5()
                            .items_center()
                            .when_some(open_path, |this, path| {
                                // Opening the note is the header's job, so it
                                // claims the click instead of letting the
                                // wrapper reveal the embed's source.
                                this.on_mouse_down(MouseButton::Left, |_, window, _| {
                                    window.prevent_default()
                                })
                                .on_click(move |_, window, cx| {
                                    open_embedded_note(&open_editor, path.clone(), window, cx);
                                })
                            })
                            .child(
                                Icon::new(IconName::Link)
                                    .size(IconSize::XSmall)
                                    .color(Color::Custom(muted_color)),
                            )
                            .child(
                                div()
                                    .text_size(
                                        block_cx
                                            .window
                                            .text_style()
                                            .font_size
                                            .to_pixels(block_cx.window.rem_size())
                                            * 0.9,
                                    )
                                    .text_color(label_color)
                                    .child(label.clone()),
                            ),
                    )
                    .map(|this| match (&state, body) {
                        (EmbedState::Ready { .. }, Some(body)) => this.child(
                            MarkdownElement::new(body, style)
                                .on_url_click(move |url, window, cx| {
                                    open_rendered_link(
                                        &link_editor,
                                        &url,
                                        source_note.as_deref(),
                                        window,
                                        cx,
                                    )
                                })
                                .image_resolver(move |destination, _cx| {
                                    resolve_image_source(
                                        destination,
                                        base_directory.as_deref(),
                                        &image_cache,
                                    )
                                })
                                .on_source_click(move |_source_index, _click_count, window, cx| {
                                    if window.default_prevented() {
                                        return false;
                                    }
                                    // The indices point into the embedded
                                    // note, not this buffer, so they cannot
                                    // be mapped to a character here; reveal
                                    // at the embed's own start instead.
                                    reveal_at_source_index(
                                        &source_click_editor,
                                        &source_range,
                                        0,
                                        0,
                                        window,
                                        cx,
                                    )
                                }),
                        ),
                        (EmbedState::Missing, _) => this.child(
                            div()
                                .text_color(muted_color)
                                .child("No note in this project answers to that name."),
                        ),
                        _ => this.child(div().text_color(muted_color).child("Loading\u{2026}")),
                    }),
            )
            .into_any_element()
    })
}

/// Renders an Obsidian callout as a tinted card: the type's icon and color, a
/// title row, and the quote's body with its `>` prefixes stripped.
///
/// A collapsible callout's title row claims its own click so it toggles
/// instead of revealing source, the way a rendered code block's copy button
/// does. Everything else in the card falls through to the wrapper and reveals
/// the markdown for editing, like any other block widget.
#[allow(clippy::too_many_arguments)]
fn render_callout_block(
    kind: CalloutKind,
    title_text: SharedString,
    title: Entity<Markdown>,
    body: Option<Entity<Markdown>>,
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    base_directory: Option<PathBuf>,
    indent_columns: u32,
    image_cache: Entity<RetainAllImageCache>,
    collapsible: bool,
    collapsed: bool,
) -> RenderBlock {
    Arc::new(move |block_cx| {
        let accent = kind.accent(block_cx.app);
        let mut style = block_markdown_style(block_cx.window, block_cx.app);
        style.link_callback = Some(Rc::new(|destination, cx| {
            destination
                .starts_with(RENDERED_TAG_SCHEME)
                .then(|| TextStyleRefinement {
                    color: Some(cx.theme().colors().text_accent),
                    background_color: Some(cx.theme().status().info_background),
                    font_style: Some(gpui::FontStyle::Normal),
                    ..Default::default()
                })
        }));
        let mut title_style = style.clone();
        title_style.base_text_style.color = accent;
        title_style.base_text_style.font_weight = FontWeight::BOLD;
        let ui_font = &theme_settings::ThemeSettings::get_global(block_cx.app).ui_font;
        title_style.base_text_style.font_family = ui_font.family.clone();
        title_style.base_text_style.font_fallbacks = ui_font.fallbacks.clone();
        title_style.container_style.text.font_family = Some(ui_font.family.clone());
        // Keeps the icons on the first line of a title that wraps.
        let title_icon = {
            let line_height = block_cx.line_height;
            move |icon: Icon| h_flex().flex_none().h(line_height).child(icon)
        };
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        // The title row is the only stateful element in the card, so the
        // block's own id is enough to keep it distinct from every other
        // callout on screen.
        let title_id = block_cx.block_id;
        let start = range.start;
        let base_directory = base_directory.clone();
        let image_cache = image_cache.clone();
        let body = body.clone();
        let toggle_editor = editor.clone();
        let toggle_range = range.clone();
        let source_click_editor = editor.clone();
        let source_range = range.clone();
        let link_editor = editor.clone();
        let link_range = range.clone();
        let title_link_editor = editor.clone();
        let title_click_editor = editor.clone();
        let title_range = range.clone();
        let title_click_range = range.clone();

        div()
            .pl(gutter_width)
            .w(block_cx.max_width)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                reveal_source_on_mouse_down(editor.clone(), start),
            )
            .child(
                v_flex()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_l_2()
                    .border_color(accent)
                    .rounded_r_md()
                    .bg(accent.opacity(0.1))
                    .child(
                        h_flex()
                            .id(title_id)
                            .debug_selector({
                                let title_text = title_text.clone();
                                move || format!("mdlp-callout-title-{title_text}")
                            })
                            .gap_1p5()
                            .items_start()
                            .when(collapsible, |this| {
                                this.on_mouse_down(MouseButton::Left, |_, window, _| {
                                    window.prevent_default()
                                })
                                .on_click(move |_, _, cx| {
                                    toggle_callout(&toggle_editor, &toggle_range, collapsed, cx);
                                })
                            })
                            .child(title_icon(
                                Icon::new(kind.icon())
                                    .size(IconSize::Small)
                                    .color(Color::Custom(accent)),
                            ))
                            .child(
                                div().min_w_0().child(
                                    MarkdownElement::new(title.clone(), title_style)
                                        .on_url_click(move |url, window, cx| {
                                            if url.starts_with(RENDERED_TAG_SCHEME) {
                                                // A tag is text: on a collapsible title
                                                // the click goes on to the row's toggle.
                                                if !collapsible {
                                                    reveal_at_source_index(
                                                        &title_link_editor,
                                                        &title_range,
                                                        0,
                                                        0,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                                return;
                                            }
                                            // Following a link must not also toggle.
                                            cx.stop_propagation();
                                            open_rendered_link(
                                                &title_link_editor,
                                                &url,
                                                None,
                                                window,
                                                cx,
                                            )
                                        })
                                        .on_source_click(move |_, _, window, cx| {
                                            // Claimed either way, so that the title does
                                            // not start a text selection instead.
                                            collapsible
                                                || reveal_at_source_index(
                                                    &title_click_editor,
                                                    &title_click_range,
                                                    0,
                                                    0,
                                                    window,
                                                    cx,
                                                )
                                        }),
                                ),
                            )
                            .when(collapsible, |this| {
                                this.child(title_icon(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(IconSize::XSmall)
                                    .color(Color::Custom(accent)),
                                ))
                            }),
                    )
                    .when_some(body, |this, body| {
                        this.child(
                            MarkdownElement::new(body, style)
                                .on_url_click(move |url, window, cx| {
                                    if url.starts_with(RENDERED_TAG_SCHEME) {
                                        reveal_at_source_index(
                                            &link_editor,
                                            &link_range,
                                            0,
                                            0,
                                            window,
                                            cx,
                                        );
                                        return;
                                    }
                                    open_rendered_link(&link_editor, &url, None, window, cx)
                                })
                                .image_resolver(move |destination, _cx| {
                                    resolve_image_source(
                                        destination,
                                        base_directory.as_deref(),
                                        &image_cache,
                                    )
                                })
                                .on_source_click(move |_source_index, _click_count, window, cx| {
                                    if window.default_prevented() {
                                        return false;
                                    }
                                    // The body's indices point into the
                                    // stripped markdown, which has had a
                                    // header line and a `>` per line removed,
                                    // so they do not map back onto buffer
                                    // characters; reveal at the callout's
                                    // start instead of at the wrong one.
                                    reveal_at_source_index(
                                        &source_click_editor,
                                        &source_range,
                                        0,
                                        0,
                                        window,
                                        cx,
                                    )
                                }),
                        )
                    }),
            )
            .into_any_element()
    })
}

/// Renders display math as a centered formula.
///
/// In replace mode (`below == false`) the widget stands in for the source
/// lines, so while the render is pending — or permanently, if the LaTeX does
/// not parse — it shows the source text instead: the buffer content must
/// never disappear. In below mode the source lines are already visible above
/// the widget, so those states render nothing.
fn render_math_block(
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    source: SharedString,
    below: bool,
    indent_columns: u32,
) -> RenderBlock {
    Arc::new(move |block_cx| {
        let editor = editor.clone();
        let start = range.start;
        // The block's origin is the editor's left edge, so centering inside
        // `max_width` alone would center on the gutter's midpoint rather than
        // the text's. `max_width` also grows with the horizontal scroll range
        // a long source line adds, so measure the visible text area instead:
        // a replace block never extends the editor's scroll range, and a
        // formula centered past the viewport could not be scrolled to.
        let gutter_width =
            block_cx.margins.gutter.full_width() + block_cx.em_width * indent_columns as f32;
        let visible_width = editor
            .upgrade()
            .and_then(|entity| {
                entity
                    .read(block_cx.app)
                    .last_bounds()
                    .map(|bounds| bounds.size.width)
            })
            .unwrap_or(block_cx.max_width + gutter_width);
        let text_width = (visible_width - gutter_width - block_cx.margins.right)
            .min(block_cx.max_width)
            .max(block_cx.em_width);
        let horizontal_padding = block_cx.em_width;
        let cx = &mut *block_cx.app;
        let font_size = theme_settings::ThemeSettings::get_global(cx).buffer_font_size(cx);
        let text_color = cx.theme().colors().editor_foreground;
        let key = MathKey {
            source: source.clone(),
            style: MathStyle::Display,
        };

        let content = match cx
            .try_global::<MathCache>()
            .and_then(|cache| cache.entries.get(&key))
        {
            Some(MathEntry::Ready {
                svg: document,
                width_em,
                height_em,
                ..
            }) => {
                let math_em = font_size * MATH_FONT_SCALE;
                let size = fit_display_math(
                    gpui::size(math_em * *width_em, math_em * *height_em),
                    text_width - horizontal_padding * 2.0,
                );
                svg()
                    .data(document)
                    .text_color(text_color)
                    .h(size.height)
                    .w(size.width)
                    .into_any_element()
            }
            _ if below => Empty.into_any_element(),
            entry => div()
                .max_w_full()
                .child(math_source_fallback(
                    block_cx.block_id,
                    source.clone(),
                    entry,
                    font_size,
                    cx,
                ))
                .into_any_element(),
        };

        div()
            .w(gutter_width + text_width)
            .pl(gutter_width + horizontal_padding)
            .pr(horizontal_padding)
            .py(block_cx.line_height * 0.25)
            .flex()
            .justify_center()
            .items_center()
            .when(!below, |this| {
                this.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    reveal_source_on_mouse_down(editor, start),
                )
            })
            .child(content)
            .into_any_element()
    })
}

/// Shrinks a display formula, keeping its aspect ratio, to the width it is
/// centered in. A formula that is wider than the text area cannot be centered
/// in it: flex centering overflows both sides equally, so the left half lands
/// on the gutter and the right half past the viewport, where nothing can
/// scroll to it. A formula that fits is returned unchanged.
fn fit_display_math(
    size: gpui::Size<gpui::Pixels>,
    available: gpui::Pixels,
) -> gpui::Size<gpui::Pixels> {
    if size.width <= available || size.width <= gpui::Pixels::ZERO {
        return size;
    }
    let scale = f32::from(available.max(gpui::Pixels::ZERO)) / f32::from(size.width);
    gpui::size(size.width * scale, size.height * scale)
}

/// The Properties card's text size, shared with the editor of a value so that
/// opening it does not move the text.
const PROPERTY_TEXT_SIZE: f32 = 0.85;

/// Parses frontmatter (YAML `---` or TOML `+++`) into Properties-card rows.
/// Deliberately shallow: top-level `key: value` lines, inline `[a, b]`
/// arrays, and block lists. Nested mappings and multi-line scalars stay
/// unparsed and are edited through the card's `</>` source view.
fn parse_frontmatter_properties(source: &str) -> Vec<FrontmatterProperty> {
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in source.split('\n') {
        lines.push((offset, line));
        offset += line.len() + 1;
    }

    let mut properties = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let (line_start, line) = lines[index];
        index += 1;
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed == "---"
            || trimmed == "+++"
            || trimmed.starts_with('#')
            || line.starts_with(char::is_whitespace)
        {
            continue;
        }
        let Some(separator) = line.find(':').or_else(|| line.find('=')) else {
            continue;
        };
        let key = line[..separator].trim();
        if key.is_empty() {
            continue;
        }
        let value_start = separator + 1;
        let raw_value = line[value_start..].trim();
        let value_span = line_start + value_start..line_start + line.len();
        let value = if raw_value.is_empty() {
            let mut items = Vec::new();
            let mut entries = Vec::new();
            let mut child_indent = None;
            while let Some((_, next)) = lines.get(index).copied() {
                let next_trimmed = next.trim();
                let continues = !next_trimmed.is_empty()
                    && (next.starts_with(char::is_whitespace) || next_trimmed.starts_with("- "));
                if !continues {
                    break;
                }
                index += 1;
                if let Some(item) = next_trimmed.strip_prefix('-') {
                    let item = unquote(item.trim());
                    if !item.is_empty() {
                        items.push(item.to_string());
                    }
                    continue;
                }
                if next_trimmed.starts_with('#') {
                    continue;
                }
                let indent = next.len() - next.trim_start().len();
                if *child_indent.get_or_insert(indent) != indent {
                    continue;
                }
                let Some((child_key, child_value)) = next_trimmed.split_once(':') else {
                    continue;
                };
                let child_value = unquote(child_value.trim());
                let child_value = if child_value.is_empty() {
                    "…"
                } else {
                    child_value
                };
                entries.push(format!("{}: {child_value}", child_key.trim()));
            }
            if !items.is_empty() {
                FrontmatterValue::List(items)
            } else if !entries.is_empty() {
                FrontmatterValue::Mapping(entries)
            } else {
                FrontmatterValue::Scalar(String::new())
            }
        } else if let Some(inner) = raw_value
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            FrontmatterValue::List(
                inner
                    .split(',')
                    .map(|item| unquote(item.trim()).to_string())
                    .filter(|item| !item.is_empty())
                    .collect(),
            )
        } else {
            FrontmatterValue::Scalar(unquote(raw_value).to_string())
        };
        properties.push(FrontmatterProperty {
            key: key.to_string(),
            value_span,
            value,
        });
    }
    properties
}

/// Shortens ISO 8601 timestamps for the Properties card. Tools that write
/// frontmatter from JavaScript store a plain date as `new Date(..)
/// .toISOString()`, i.e. midnight UTC, so that case shows as the date alone
/// rather than shifting to the previous day in western timezones. The source
/// text is untouched; editing the value still shows it verbatim.
fn display_scalar_property(text: &str) -> String {
    use chrono::{DateTime, Local, NaiveDateTime, NaiveTime, Utc};

    if let Ok(timestamp) = DateTime::parse_from_rfc3339(text) {
        let utc = timestamp.with_timezone(&Utc);
        if utc.time() == NaiveTime::MIN {
            return utc.format("%Y-%m-%d").to_string();
        }
        return timestamp
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
    }
    if let Ok(timestamp) = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f") {
        return if timestamp.time() == NaiveTime::MIN {
            timestamp.format("%Y-%m-%d").to_string()
        } else {
            timestamp.format("%Y-%m-%d %H:%M").to_string()
        };
    }
    text.to_string()
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

/// Re-resolves a scalar property's value span from live text (spans captured
/// at render time go stale whenever an edit lands before the widget
/// refreshes). Returns the absolute byte range starting right after the
/// separator, and its current text.
fn resolve_property_value_span(
    snapshot: &MultiBufferSnapshot,
    frontmatter_range: &Range<Anchor>,
    key: &str,
) -> Option<(Range<usize>, String)> {
    let start = frontmatter_range.start.to_offset(snapshot).0;
    let end = frontmatter_range.end.to_offset(snapshot).0;
    if start > end || end > snapshot.len().0 {
        return None;
    }
    let source: String = snapshot
        .text_for_range(MultiBufferOffset(start)..MultiBufferOffset(end))
        .collect();
    let property = parse_frontmatter_properties(&source)
        .into_iter()
        .find(|property| property.key == key)?;
    if !matches!(property.value, FrontmatterValue::Scalar(_)) {
        return None;
    }
    let text = source.get(property.value_span.clone())?.to_string();
    let span = start + property.value_span.start..start + property.value_span.end;
    Some((span, text))
}

/// Rewrites `key`'s value in place; used by the bool checkbox toggle.
fn set_property_value(
    editor: &WeakEntity<Editor>,
    frontmatter_range: &Range<Anchor>,
    key: &str,
    new_value: &str,
    cx: &mut App,
) {
    editor
        .update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let Some((span, _)) = resolve_property_value_span(&snapshot, frontmatter_range, key)
            else {
                return;
            };
            editor.buffer().update(cx, |multibuffer, cx| {
                multibuffer.edit(
                    [(
                        MultiBufferOffset(span.start)..MultiBufferOffset(span.end),
                        format!(" {new_value}"),
                    )],
                    None,
                    cx,
                );
            });
        })
        .log_err();
}

/// Starts editing `key`'s value in place: mounts a focused single-line editor
/// in the property's row, committing on enter/tab/blur and cancelling on
/// escape.
fn start_property_edit(
    weak_editor: WeakEntity<Editor>,
    frontmatter_range: Range<Anchor>,
    key: String,
    cursor: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(main_editor) = weak_editor.upgrade() else {
        return;
    };
    main_editor.update(cx, |editor, cx| {
        commit_active_property(editor, cx);
    });

    let snapshot = main_editor.read(cx).buffer().read(cx).snapshot(cx);
    let Some((_, raw_value)) = resolve_property_value_span(&snapshot, &frontmatter_range, &key)
    else {
        return;
    };

    let property_editor = cx.new(|cx| {
        let mut editor = Editor::auto_height_unbounded(1, window, cx);
        editor.set_soft_wrap();
        editor.set_offset_content(false, cx);
        editor.set_text_style_refinement(TextStyleRefinement {
            font_size: Some(rems(PROPERTY_TEXT_SIZE).into()),
            line_height: Some(gpui::phi()),
            ..Default::default()
        });
        let value = raw_value.trim();
        editor.set_text(value, window, cx);
        if let Some(cursor) = cursor {
            // The card shows the value without its quotes.
            let quote = (value.len() - unquote(value).len()) / 2;
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let cursor = snapshot.clip_offset(MultiBufferOffset(quote + cursor), text::Bias::Left);
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([cursor..cursor])
            });
        }
        editor
    });
    install_property_editor(
        weak_editor,
        main_editor,
        frontmatter_range,
        PropertyEditTarget::Value { key },
        property_editor,
        window,
        cx,
    );
}

/// Starts the Obsidian-style "Add property" flow: an inline key editor whose
/// commit inserts a `<key>: ` line, chaining into editing its value.
fn start_add_property(
    weak_editor: WeakEntity<Editor>,
    frontmatter_range: Range<Anchor>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(main_editor) = weak_editor.upgrade() else {
        return;
    };
    main_editor.update(cx, |editor, cx| {
        commit_active_property(editor, cx);
    });

    let property_editor = cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text("Property name", window, cx);
        editor
    });
    install_property_editor(
        weak_editor,
        main_editor,
        frontmatter_range,
        PropertyEditTarget::NewKey,
        property_editor,
        window,
        cx,
    );
}

fn install_property_editor(
    weak_editor: WeakEntity<Editor>,
    main_editor: Entity<Editor>,
    frontmatter_range: Range<Anchor>,
    target: PropertyEditTarget,
    property_editor: Entity<Editor>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut subscriptions = Vec::new();
    main_editor.update(cx, |_, cx| {
        subscriptions.push(cx.subscribe(
            &property_editor,
            |editor, blurred, event: &EditorEvent, cx| {
                // Only commit if this editor is still the active property:
                // when Enter chains the key editor into the value editor, the
                // old editor's blur must not commit (and clear) the new one.
                if matches!(event, EditorEvent::Blurred)
                    && editor
                        .addon::<LivePreviewAddon>()
                        .and_then(|addon| addon.active_property.as_ref())
                        .is_some_and(|active| active.editor == blurred)
                {
                    commit_active_property(editor, cx);
                }
            },
        ));
    });

    property_editor.update(cx, |editor, _| {
        let weak = weak_editor.clone();
        let chain_range = frontmatter_range.clone();
        subscriptions.push(editor.register_action::<editor::actions::Newline>(
            move |_, window, cx| {
                let created_key = weak
                    .update(cx, |editor, cx| commit_active_property(editor, cx))
                    .ok()
                    .flatten();
                match created_key {
                    // Enter in the key editor chains straight into editing
                    // the new property's value, like Obsidian.
                    Some(key) => start_property_edit(
                        weak.clone(),
                        chain_range.clone(),
                        key,
                        None,
                        window,
                        cx,
                    ),
                    None => {
                        weak.update(cx, |editor, cx| refocus_main_editor(editor, window, cx))
                            .log_err();
                    }
                }
            },
        ));
        let weak = weak_editor.clone();
        subscriptions.push(
            editor.register_action::<editor::actions::Tab>(move |_, window, cx| {
                weak.update(cx, |editor, cx| {
                    commit_active_property(editor, cx);
                    refocus_main_editor(editor, window, cx);
                })
                .log_err();
            }),
        );
        let weak = weak_editor.clone();
        subscriptions.push(editor.register_action::<editor::actions::Cancel>(
            move |_, window, cx| {
                weak.update(cx, |editor, cx| {
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        addon.active_property = None;
                    }
                    refocus_main_editor(editor, window, cx);
                    cx.notify();
                })
                .log_err();
            },
        ));
    });

    let focus_handle = property_editor.read(cx).focus_handle(cx);
    window.focus(&focus_handle, cx);

    main_editor.update(cx, |editor, cx| {
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.active_property = Some(ActivePropertyEdit {
                frontmatter_range,
                target,
                editor: property_editor,
                _subscriptions: subscriptions,
            });
        }
        cx.notify();
    });
}

/// Writes the active property editor's text back into the frontmatter.
/// Returns the key of a property line the commit just created, so Enter in
/// the "Add property" key editor can chain into editing its value.
fn commit_active_property(editor: &mut Editor, cx: &mut Context<Editor>) -> Option<String> {
    let active = editor
        .addon_mut::<LivePreviewAddon>()
        .and_then(|addon| addon.active_property.take())?;
    let text = active
        .editor
        .read(cx)
        .text(cx)
        .replace('\n', " ")
        .trim()
        .to_string();
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    match active.target {
        PropertyEditTarget::Value { key } => {
            let Some((span, current)) =
                resolve_property_value_span(&snapshot, &active.frontmatter_range, &key)
            else {
                cx.notify();
                return None;
            };
            if current.trim() == text {
                cx.notify();
                return None;
            }
            let replacement = if text.is_empty() {
                String::new()
            } else {
                format!(" {text}")
            };
            editor.buffer().update(cx, |multibuffer, cx| {
                multibuffer.edit(
                    [(
                        MultiBufferOffset(span.start)..MultiBufferOffset(span.end),
                        replacement,
                    )],
                    None,
                    cx,
                );
            });
            cx.notify();
            None
        }
        PropertyEditTarget::NewKey => {
            let key = text.trim_end_matches(':').trim().to_string();
            if key.is_empty() || key.contains(':') {
                cx.notify();
                return None;
            }
            // Insert before the closing delimiter, which is the last line of
            // the frontmatter block's range.
            let end_row = active.frontmatter_range.end.to_point(&snapshot).row;
            let insert_at = Point::new(end_row, 0).to_offset(&snapshot);
            editor.buffer().update(cx, |multibuffer, cx| {
                multibuffer.edit([(insert_at..insert_at, format!("{key}: \n"))], None, cx);
            });
            cx.notify();
            Some(key)
        }
    }
}

fn render_frontmatter_block(
    editor: WeakEntity<Editor>,
    range: Range<Anchor>,
    source: String,
) -> RenderBlock {
    let properties = Arc::new(parse_frontmatter_properties(&source));

    Arc::new(move |block_cx| {
        let colors = block_cx.app.theme().colors().clone();
        let gutter_width = block_cx.margins.gutter.full_width();
        let max_width = block_cx.max_width;
        // An editor rounds its line height to whole pixels. Unrounded, a
        // wrapped value would change height when its editor opens.
        let line_height = gpui::phi()
            .to_pixels(rems(PROPERTY_TEXT_SIZE).into(), block_cx.window.rem_size())
            .round();

        // The editor mounted in the row being edited, if any.
        let active = editor.upgrade().and_then(|entity| {
            let editor_ref = entity.read(block_cx.app);
            let snapshot = editor_ref
                .buffer()
                .read(block_cx.app)
                .snapshot(block_cx.app);
            editor_ref
                .addon::<LivePreviewAddon>()
                .and_then(|addon| addon.active_property.as_ref())
                .filter(|active| {
                    active.frontmatter_range.start.to_offset(&snapshot)
                        == range.start.to_offset(&snapshot)
                })
                .map(|active| (active.target.clone(), active.editor.clone()))
        });

        let reveal_source = {
            let weak = editor.clone();
            let reveal_range = range.clone();
            move |window: &mut Window, cx: &mut App| {
                weak.update(cx, |editor, cx| {
                    if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                        addon.source_revealed = Some(reveal_range.clone());
                    }
                    let snapshot = editor.buffer().read(cx).snapshot(cx);
                    let offset = reveal_range.start.to_offset(&snapshot);
                    editor.change_selections(Default::default(), window, cx, |selections| {
                        selections.select_ranges([offset..offset]);
                    });
                })
                .log_err();
            }
        };

        // Reveal the frontmatter's raw source, mirroring the table widget's
        // `</>` button in its right-hand rail.
        let source_button = div()
            .id("mdlp-frontmatter-source")
            .h(gpui::px(22.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(colors.text_muted)
            .opacity(0.)
            .group_hover("mdlp-frontmatter", |this| this.opacity(0.7))
            .hover(|this| this.opacity(1.))
            .child(
                Icon::new(IconName::Code)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .tooltip(ui::Tooltip::text("Edit frontmatter source"))
            .on_mouse_down(MouseButton::Left, {
                let reveal_source = reveal_source.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    reveal_source(window, cx);
                }
            });

        // Styled after Zed's own markdown preview, which renders frontmatter
        // as a bordered two-column table with a muted key column.
        let mut table = v_flex();

        for (index, property) in properties.iter().enumerate() {
            let key = property.key.clone();
            let active_value_editor = match &active {
                Some((PropertyEditTarget::Value { key: active_key }, active_editor))
                    if *active_key == key =>
                {
                    Some(active_editor.clone())
                }
                _ => None,
            };

            let value_element: AnyElement = if let Some(active_editor) = active_value_editor {
                div()
                    .w_full()
                    .px_1()
                    .child(active_editor)
                    .into_any_element()
            } else {
                match &property.value {
                    FrontmatterValue::List(items) | FrontmatterValue::Mapping(items) => h_flex()
                        .id(("mdlp-property-list", index))
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .gap_1()
                        .cursor_pointer()
                        .children(items.iter().map(|item| {
                            div()
                                .min_w_0()
                                .max_w_full()
                                .px_1p5()
                                .rounded_md()
                                .bg(colors.element_background)
                                .child(SharedString::from(item.clone()))
                        }))
                        .tooltip(ui::Tooltip::text(
                            if matches!(property.value, FrontmatterValue::List(_)) {
                                "Edit list in source"
                            } else {
                                "Edit in source"
                            },
                        ))
                        .on_mouse_down(MouseButton::Left, {
                            let reveal_source = reveal_source.clone();
                            move |_, window, cx| {
                                cx.stop_propagation();
                                reveal_source(window, cx);
                            }
                        })
                        .into_any_element(),
                    FrontmatterValue::Scalar(text) if text == "true" || text == "false" => {
                        let checked = text == "true";
                        let weak = editor.clone();
                        let toggle_range = range.clone();
                        Checkbox::new(
                            ("mdlp-property-bool", index),
                            if checked {
                                ToggleState::Selected
                            } else {
                                ToggleState::Unselected
                            },
                        )
                        .on_click(move |_, _, cx| {
                            set_property_value(
                                &weak,
                                &toggle_range,
                                &key,
                                if checked { "false" } else { "true" },
                                cx,
                            );
                        })
                        .into_any_element()
                    }
                    FrontmatterValue::Scalar(text) => {
                        let weak = editor.clone();
                        let edit_range = range.clone();
                        let shown = display_scalar_property(text);
                        // A date is shown in another form than it is written
                        // in, so a position in it means nothing in the source.
                        let shown_as_written = shown == *text;
                        let shown = StyledText::new(shown);
                        let layout = shown.layout().clone();
                        let is_empty = text.is_empty();
                        div()
                            .id(("mdlp-property-value", index))
                            .w_full()
                            .px_1()
                            .rounded_sm()
                            .cursor_text()
                            .hover(|this| this.bg(colors.element_hover))
                            .map(|this| {
                                if is_empty {
                                    this.text_color(colors.text_muted).child("Empty")
                                } else {
                                    this.child(shown)
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                cx.stop_propagation();
                                let cursor = (shown_as_written && !is_empty).then(|| match layout
                                    .index_for_position(event.position)
                                {
                                    Ok(index) | Err(index) => index,
                                });
                                start_property_edit(
                                    weak.clone(),
                                    edit_range.clone(),
                                    key.clone(),
                                    cursor,
                                    window,
                                    cx,
                                );
                            })
                            .into_any_element()
                    }
                }
            };

            table = table.child(
                h_flex()
                    .items_stretch()
                    .child(
                        div()
                            .w(rems(9.))
                            .flex_none()
                            .px_2()
                            .py_1()
                            .border_l_1()
                            .border_r_1()
                            .border_b_1()
                            .when(index == 0, |this| this.border_t_1())
                            .border_color(colors.border_variant)
                            .bg(colors.elevated_surface_background)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(property.key.clone())),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("mdlp-property-{index}"))
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .border_r_1()
                            .border_b_1()
                            .when(index == 0, |this| this.border_t_1())
                            .border_color(colors.border_variant)
                            .flex()
                            .items_center()
                            .child(value_element),
                    ),
            );
        }

        let add_property: AnyElement =
            if let Some((PropertyEditTarget::NewKey, active_editor)) = &active {
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Icon::new(IconName::Plus)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(div().w_full().child(active_editor.clone()))
                    .into_any_element()
            } else {
                let weak = editor.clone();
                let add_range = range.clone();
                h_flex()
                    .id("mdlp-add-property")
                    .gap_1p5()
                    .items_center()
                    .cursor_pointer()
                    .text_color(colors.text_muted)
                    .opacity(0.6)
                    .hover(|this| this.opacity(1.))
                    .child(
                        Icon::new(IconName::Plus)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child("Add property")
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        start_add_property(weak.clone(), add_range.clone(), window, cx);
                    })
                    .into_any_element()
            };
        div()
            .pl(gutter_width)
            .w(max_width)
            .pb(gpui::px(4.))
            .group("mdlp-frontmatter")
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                v_flex()
                    // Zed's markdown preview leaves generous air above the
                    // frontmatter table; without it the card hugs the tab
                    // bar. The padding lives on this opaquely-painted wrapper
                    // rather than the block's outer div: the editor still
                    // paints the replaced first line's cursor at the block's
                    // origin, and the background is what keeps that bar from
                    // showing through the breathing room.
                    .pt(gpui::px(14.))
                    .bg(colors.editor_background)
                    .gap_1()
                    .text_size(rems(PROPERTY_TEXT_SIZE))
                    .line_height(line_height)
                    .child(
                        h_flex()
                            .items_start()
                            // Without `min_w_0` the table is as wide as its
                            // longest value, and nothing in it wraps.
                            .child(table.flex_1().min_w_0())
                            .child(v_flex().flex_none().w(gpui::px(22.)).child(source_button)),
                    )
                    .child(add_property),
            )
            .into_any_element()
    })
}

const QUARTO_EXTENSION: &str = "qmd";

/// Extensions of the files that are notes: what wikilinks resolve to and
/// the note graph draws. Quarto documents are Markdown with extras.
pub fn is_note_extension(extension: &str) -> bool {
    extension == "md" || extension == QUARTO_EXTENSION
}

/// Quarto's cross-reference kinds (`@fig-plot`, `@tbl-results`, …), whose
/// keys share the citation syntax: <https://quarto.org/docs/authoring/cross-references.html>.
fn is_quarto_cross_reference(key: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "fig", "tbl", "lst", "sec", "eq", "tip", "nte", "wrn", "imp", "cau", "thm", "lem", "cor",
        "prp", "cnj", "def", "exm", "exr", "sol", "rem", "alg",
    ];
    // Quarto capitalizes the label for a reference that opens a sentence:
    // `@Fig-plot` renders as "Figure 1".
    key.split_once('-').is_some_and(|(prefix, rest)| {
        !rest.is_empty() && PREFIXES.contains(&prefix.to_ascii_lowercase().as_str())
    })
}

/// Extensions live preview treats as images. Shared by the `![[embed]]`
/// scanner and the on-disk change watcher so the two agree on what counts.
fn is_image_extension(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp"
    )
}

/// What a link destination names once its markdown syntax is read: enclosing
/// `<...>`, backslash escapes, and character references. The syntax tree only
/// gives the source text.
fn parse_link_destination(source: &str) -> String {
    let link = format!("[]({source})");
    pulldown_cmark::Parser::new(&link)
        .find_map(|event| match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                Some(dest_url.to_string())
            }
            _ => None,
        })
        .unwrap_or_else(|| source.to_string())
}

/// `<https://a.b/c d>` may contain spaces, which a URL may not. Encoding them
/// here keeps the platform from doing it, since macOS then also encodes the
/// `%` of the escapes already there.
fn encode_url_spaces(url: &str) -> Cow<'_, str> {
    if url.contains(' ') {
        Cow::Owned(url.replace(' ', "%20"))
    } else {
        Cow::Borrowed(url)
    }
}

fn resolve_image_source(
    destination: &str,
    base_directory: Option<&std::path::Path>,
    image_cache: &Entity<RetainAllImageCache>,
) -> Option<ImageSource> {
    if destination.starts_with("data:") {
        return None;
    }
    if destination.starts_with("http://") || destination.starts_with("https://") {
        return Some(ImageSource::Resource(Resource::Uri(SharedUri::from(
            encode_url_spaces(destination).into_owned(),
        ))));
    }
    let path = local_image_path(destination, base_directory)?;
    // Deliberately not `ImageSource::Resource`: that reads through gpui's
    // app-level asset cache, which has no eviction, so a file rewritten in
    // place would keep serving its first-decoded bitmap. Routing every local
    // image through the editor's own cache is what makes the eviction in
    // `register_editor` possible.
    let resource = Resource::Path(Arc::from(path.as_path()));
    let image_cache = image_cache.clone();
    Some(ImageSource::Custom(Arc::new(move |window, cx| {
        image_cache.update(cx, |image_cache, cx| {
            image_cache.load(&resource, window, cx)
        })
    })))
}

/// The on-disk file an image link points at, or `None` for remote and
/// data-URI images and for links whose file does not exist.
fn local_image_path(destination: &str, base_directory: Option<&Path>) -> Option<PathBuf> {
    if destination.starts_with("data:")
        || destination.starts_with("http://")
        || destination.starts_with("https://")
    {
        return None;
    }
    // Markdown links percent-encode spaces; the filesystem stores them raw.
    let decoded = urlencoding::decode(destination)
        .map(|decoded| decoded.into_owned())
        .unwrap_or_else(|_| destination.to_string());
    let path = Path::new(&decoded);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_directory?.join(path)
    };
    // Canonicalizing proves the file exists *and* collapses `..` and symlinks,
    // so a note that spells its image `../images/x.png` keys the cache by the
    // same path the worktree reports when that file changes. Without it the two
    // spellings hash differently and the eviction in `register_editor` silently
    // matches nothing — which is the common case, since a shared `images/`
    // folder beside the notes is an ordinary vault layout.
    std::fs::canonicalize(&path).ok()
}

/// The right-click menu for an image widget. Its reveal entry targets the
/// image file, where the editor's default menu would target the note.
fn image_context_menu(
    image_path: Option<PathBuf>,
    project: Option<Entity<Project>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    ContextMenu::build(window, cx, |menu, _, _| {
        let reveal_path = image_path.clone();
        menu.item(
            ContextMenuEntry::new(ui::utils::reveal_in_file_manager_label(false))
                .disabled(image_path.is_none())
                .handler(move |_, cx| {
                    let Some(path) = reveal_path.as_deref() else {
                        return;
                    };
                    match project.as_ref() {
                        Some(project) => {
                            project.update(cx, |project, cx| project.reveal_path(path, cx))
                        }
                        None => cx.reveal_path(path),
                    }
                }),
        )
    })
}

/// Rendered prose, and the editor of a table cell, must retain the source
/// editor's metrics rather than the UI typography that `MarkdownFont::Editor`
/// and small editors use.
fn note_typography(cx: &App) -> TextStyleRefinement {
    let settings = theme_settings::ThemeSettings::get_global(cx);
    TextStyleRefinement {
        font_family: Some(note_font(cx).family),
        font_features: Some(settings.buffer_font.features.clone()),
        font_fallbacks: settings.buffer_font.fallbacks.clone(),
        font_size: Some(settings.buffer_font_size(cx).into()),
        font_weight: Some(settings.buffer_font.weight),
        line_height: Some(gpui::relative(settings.buffer_line_height.value())),
        ..Default::default()
    }
}

fn block_markdown_style(window: &Window, cx: &App) -> MarkdownStyle {
    let mut style = MarkdownStyle::themed(MarkdownFont::Editor, window, cx);
    // A quote marker needs foreground contrast; theme borders can blend into the editor background.
    let quote_settings = MarkdownLivePreviewSettings::get_global(cx);
    style.block_quote_border_width = quote_settings.block_quote_border_width.map(gpui::px);
    style.block_quote_gap = quote_settings.block_quote_gap.map(gpui::px);
    let colors = cx.theme().colors();
    style.block_quote_border_color =
        match MarkdownLivePreviewSettings::get_global(cx).block_quote_border_color {
            settings::MarkdownQuoteBorderColor::Accent => colors.text_accent,
            settings::MarkdownQuoteBorderColor::Text => colors.editor_foreground,
            settings::MarkdownQuoteBorderColor::MutedText => colors.text_muted,
            settings::MarkdownQuoteBorderColor::LineNumber => colors.editor_line_number,
        };
    let settings = theme_settings::ThemeSettings::get_global(cx);
    let font_family = note_font(cx).family;
    let typography = note_typography(cx);
    style.base_text_style.refine(&typography);
    style.base_text_style.font_fallbacks = settings.buffer_font.fallbacks.clone();
    style.container_style.text = typography;
    style.paragraph_line_height = gpui::relative(settings.buffer_line_height.value());
    style.heading.text.font_family = Some(font_family.clone());
    let code_font_family = settings.markdown_preview_code_font_family().clone();
    style.inline_code.font_family = Some(code_font_family.clone());
    style.code_block.text.font_family = Some(code_font_family);

    let heading = |level| {
        let metrics = heading_metrics(Some(level), cx);
        Some(TextStyleRefinement {
            font_family: Some(font_family.clone()),
            font_size: Some(metrics.font_size.into()),
            font_weight: Some(metrics.text.font_weight),
            color: (level == 6).then_some(cx.theme().colors().text_muted),
            line_height: Some(metrics.content_line_height.into()),
            ..Default::default()
        })
    };
    style.heading_level_styles = Some(HeadingLevelStyles {
        h1: heading(1),
        h2: heading(2),
        h3: heading(3),
        h4: heading(4),
        h5: heading(5),
        h6: heading(6),
    });
    style
}

// --- Marker extraction ---

fn extract_markers(editor: &Editor, cx: &App) -> Option<MarkerSet> {
    let multibuffer = editor.buffer().read(cx);
    let buffer = multibuffer.as_singleton()?;
    // Extraction reads tree-sitter's byte offsets, which are buffer-relative,
    // and anchors them as multibuffer offsets. An expanded diff hunk splices
    // the deleted rows into the multibuffer's coordinate space, so the two
    // stop agreeing and every decoration below the hunk lands shifted by the
    // deleted text's length — replacing the wrong rows and concealing the
    // wrong spans, which reads as missing text. Reviewing a diff wants
    // unconcealed source anyway; the preview returns when the hunks collapse
    // (`DiffHunksToggled` drives that recompute, since collapsing edits no
    // buffer text and so reparses nothing).
    if multibuffer.has_expanded_diff_hunks_in_ranges(&[Anchor::Min..Anchor::Max], cx) {
        return None;
    }
    let buffer = buffer.read(cx);
    let language = buffer.language()?;
    if language.name() != LanguageName::new(MARKDOWN) {
        return None;
    }
    let buffer_snapshot = buffer.snapshot();
    let multibuffer_snapshot = editor.buffer().read(cx).snapshot(cx);
    let text = buffer_snapshot.text();

    let mut extraction = Extraction {
        text: &text,
        snapshot: &multibuffer_snapshot,
        prose_regions: Vec::new(),
        code_spans: Vec::new(),
        heading_regions: Vec::new(),
        last_table_end_row: None,
        references_heading: None,
        inline: Vec::new(),
        blocks: Vec::new(),
        strikethrough: Vec::new(),
        italic: Vec::new(),
        bold: Vec::new(),
        false_emphasis: Vec::new(),
        link_text: Vec::new(),
        definitions: Vec::new(),
        definition_ranges: Vec::new(),
        ordered_markers: Vec::new(),
        citations: Vec::new(),
        citation_groups: Vec::new(),
        bare_citations: Vec::new(),
        highlights: Vec::new(),
        colored_highlights: Default::default(),
        tags: Vec::new(),
        code: Vec::new(),
        bracket_math: Vec::new(),
        quarto: buffer
            .file()
            .is_some_and(|file| file.path().extension() == Some(QUARTO_EXTENSION)),
    };

    let mut block_roots = Vec::new();
    let mut inline_roots = Vec::new();
    let mut delimiters = Vec::new();
    for layer in buffer_snapshot.syntax_layers() {
        match layer.language.name().as_ref() {
            MARKDOWN => block_roots.push(layer.node()),
            MARKDOWN_INLINE => {
                collect_bracket_math_delimiters(layer.node(), &text, &mut delimiters);
                inline_roots.push(layer.node());
            }
            _ => {}
        }
    }
    delimiters.sort_by_key(|(range, _)| range.start);
    for root in block_roots {
        extraction.walk_block_layer(root, &delimiters);
    }
    extraction.claim_bracket_math(delimiters);
    extraction.bracket_math.sort_by_key(|range| range.start);
    for root in inline_roots {
        extraction.walk_inline_layer(root);
    }

    extraction.scan_wikilinks();
    extraction.scan_citations();
    extraction.scan_footnotes();
    extraction.scan_highlights();
    extraction.scan_tags();
    // Pandoc syntax that plain notes never meant: a `:::` or `{#id}` in a
    // `.md` note stays text, as it always has.
    if extraction.quarto {
        extraction.scan_quarto_callouts();
        extraction.scan_quarto_attributes();
    }
    let soft_breaks = extraction.soft_breaks();

    let Extraction {
        inline,
        mut blocks,
        references_heading,
        strikethrough,
        italic,
        bold,
        false_emphasis,
        link_text,
        definitions,
        definition_ranges,
        ordered_markers,
        citations,
        citation_groups,
        bare_citations,
        highlights,
        colored_highlights,
        tags,
        code,
        ..
    } = extraction;

    // Blocks from different layers can overlap (e.g. an image inside a table
    // row); keep the outermost region and drop any block nested in or
    // overlapping a previous one.
    blocks.sort_by(|a, b| {
        let a_start = a.range.start.to_offset(&multibuffer_snapshot);
        let b_start = b.range.start.to_offset(&multibuffer_snapshot);
        a_start.cmp(&b_start).then_with(|| {
            let a_end = a.range.end.to_offset(&multibuffer_snapshot);
            let b_end = b.range.end.to_offset(&multibuffer_snapshot);
            b_end.cmp(&a_end)
        })
    });
    let mut last_end = 0;
    blocks.retain(|block| {
        let start = block.range.start.to_offset(&multibuffer_snapshot).0;
        let end = block.range.end.to_offset(&multibuffer_snapshot).0;
        if start < last_end {
            false
        } else {
            last_end = end;
            true
        }
    });

    Some(MarkerSet {
        inline,
        blocks,
        references_heading,
        strikethrough,
        italic,
        bold,
        false_emphasis,
        link_text,
        definitions: definitions.join("\n"),
        definition_ranges,
        ordered_markers,
        citations,
        citation_groups,
        bare_citations,
        highlights,
        colored_highlights,
        tags,
        code,
        soft_breaks,
    })
}

struct Extraction<'a> {
    text: &'a str,
    snapshot: &'a MultiBufferSnapshot,
    /// Prose regions (the block grammar's `inline` nodes), and the code spans
    /// and `\(...\)`/`\[...\]` formulas within them, used to scan for
    /// wikilinks and the like only where they can occur.
    prose_regions: Vec<Range<usize>>,
    code_spans: Vec<Range<usize>>,
    /// The text of ATX headings, where formulas pair as in a paragraph.
    heading_regions: Vec<Range<usize>>,
    /// End row of the last table block pushed, for deduplicating table nodes
    /// that fall inside an already-claimed textual table.
    last_table_end_row: Option<u32>,
    inline: Vec<InlineMarker>,
    blocks: Vec<BlockMarker>,
    references_heading: Option<Range<Anchor>>,
    strikethrough: Vec<Range<Anchor>>,
    italic: Vec<Range<Anchor>>,
    bold: Vec<Range<Anchor>>,
    false_emphasis: Vec<Range<Anchor>>,
    link_text: Vec<Range<Anchor>>,
    definitions: Vec<String>,
    definition_ranges: Vec<Range<Anchor>>,
    ordered_markers: Vec<Range<Anchor>>,
    citations: Vec<Range<Anchor>>,
    citation_groups: Vec<Range<Anchor>>,
    bare_citations: Vec<Range<Anchor>>,
    highlights: Vec<Range<Anchor>>,
    colored_highlights: [Vec<Range<Anchor>>; HIGHLIGHT_COLORS.len()],
    tags: Vec<Range<Anchor>>,
    /// Inline code content (between the backticks), styled like the
    /// preview's pill: plain text color on a faint background.
    code: Vec<Range<Anchor>>,
    /// Claimed `\(...\)` and `\[...\]` constructs, delimiters included,
    /// sorted and disjoint.
    bracket_math: Vec<Range<usize>>,
    /// A Quarto document, whose `@fig-…`-style keys are cross-references
    /// that Quarto resolves, not citations.
    quarto: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BracketMathDelimiter {
    OpenInline,
    CloseInline,
    OpenDisplay,
    CloseDisplay,
}

/// Where a syntax node sits relative to the claimed bracket formulas.
enum BracketMathOverlap {
    Clear,
    Inside,
    Straddles,
}

/// Collects the `\(`, `\)`, `\[`, and `\]` escapes of an inline tree, in no
/// particular order. Working from the tree rather than the text means a
/// formula's `\\[2pt]` line break is the escape `\\` followed by `[`, not an
/// opening `\[`, and code spans and `$` math are skipped for free.
fn collect_bracket_math_delimiters(
    root: tree_sitter::Node,
    text: &str,
    delimiters: &mut Vec<(Range<usize>, BracketMathDelimiter)>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            // `Foo_\(bar\)` in a destination escapes a URL's parentheses.
            "code_span" | "latex_block" | "html_tag" | "uri_autolink" | "email_autolink"
            | "link_destination" | "link_title" => {}
            "backslash_escape" => {
                let delimiter = match text.get(node.byte_range()) {
                    Some(r"\(") => BracketMathDelimiter::OpenInline,
                    Some(r"\)") => BracketMathDelimiter::CloseInline,
                    Some(r"\[") => BracketMathDelimiter::OpenDisplay,
                    Some(r"\]") => BracketMathDelimiter::CloseDisplay,
                    _ => continue,
                };
                delimiters.push((node.byte_range(), delimiter));
            }
            _ => push_children(node, &mut stack),
        }
    }
}

impl Extraction<'_> {
    /// A paragraph's line breaks that render as a space: not a hard break
    /// (two trailing spaces or a backslash), and not followed by a block
    /// quote marker, whose line keeps its own decoration.
    fn soft_breaks(&self) -> Vec<Range<Anchor>> {
        let mut soft_breaks = Vec::new();
        for region in &self.prose_regions {
            let Some(prose) = self.text.get(region.clone()) else {
                continue;
            };
            for (index, _) in prose.match_indices('\n') {
                let before = &prose[..index];
                let trimmed = before.trim_end_matches([' ', '\t']);
                let trailing = before.len() - trimmed.len();
                if trailing >= 2 || trimmed.ends_with('\\') {
                    continue;
                }
                let after = &prose[index + 1..];
                let next = after.trim_start_matches([' ', '\t']);
                if next.is_empty() || next.starts_with(['>', '\n']) {
                    continue;
                }
                let start = region.start + trimmed.len();
                let end = region.start + index + 1 + (after.len() - next.len());
                soft_breaks.push(self.anchor_range(start..end));
            }
        }
        soft_breaks
    }

    fn anchor_range(&self, range: Range<usize>) -> Range<Anchor> {
        // Bias the anchors inward so text inserted at the boundaries falls
        // outside the hidden range rather than growing it.
        self.snapshot.anchor_after(MultiBufferOffset(range.start))
            ..self.snapshot.anchor_before(MultiBufferOffset(range.end))
    }

    fn hide(&mut self, range: Range<usize>, reveal_span: Range<usize>) {
        if range.start < range.end {
            self.inline.push(InlineMarker {
                range: self.anchor_range(range),
                kind: InlineKind::Hide {
                    reveal_span: self.anchor_range(reveal_span),
                },
            });
        }
    }

    /// Claims a `latex_block` node (`$x$` or `$$x$$`) as a math marker
    /// spanning the delimiters as well as the body, so concealing it replaces
    /// the whole construct with one typeset image.
    ///
    /// The grammar treats a run of one or more `$` as the delimiter, so the
    /// opening run's length is what separates inline from display math.
    /// Following Obsidian, `$...$` requires a non-space immediately inside
    /// each delimiter — so prose like "cost $5 and $10" stays prose — and,
    /// following Pandoc, no digit right after the closing `$`, while
    /// `$$...$$` tolerates padding. Display math that sits alone on its lines
    /// becomes a centered block; mid-line `$$...$$` renders inline (in
    /// compact text style) because a block replacement would swallow its
    /// neighbors and display-style layout cannot fit within a line.
    fn latex(&mut self, node: tree_sitter::Node) {
        let mut delimiters = Vec::new();
        for index in 0..node.child_count() {
            let Some(child) = node.child(index) else {
                continue;
            };
            if child.kind() == "latex_span_delimiter" {
                delimiters.push(child);
            }
        }
        // An unterminated `$` parses without a closing delimiter; leave it as
        // plain text so typing a lone dollar sign does not flicker.
        let (Some(open), Some(close)) = (delimiters.first(), delimiters.last()) else {
            return;
        };
        if delimiters.len() < 2 || open.end_byte() > close.start_byte() {
            return;
        }

        let Some(source) = self.text.get(open.end_byte()..close.start_byte()) else {
            return;
        };
        if source.trim().is_empty() {
            return;
        }

        let display = open.byte_range().len() >= 2;
        if !display
            && (source.starts_with(|c: char| c.is_whitespace())
                || source.ends_with(|c: char| c.is_whitespace())
                || closes_before_digit(self.text, close.end_byte()))
        {
            return;
        }

        if display && self.node_is_alone_on_its_lines(node) {
            let (start_row, end_row) = self.node_rows(node);
            let height_estimate = (end_row - start_row + 1).max(2);
            self.push_block_rows(
                start_row,
                end_row,
                height_estimate,
                BlockRenderKind::Math {
                    source: source.to_string(),
                },
            );
            return;
        }

        self.inline.push(InlineMarker {
            range: self.anchor_range(node.byte_range()),
            kind: InlineKind::Math {
                source: SharedString::from(source.to_string()),
                // Mid-line `$$...$$` also uses inline (text) style: display
                // style stacks limits and full-size fractions, which cannot
                // fit within a fixed-height editor line.
                style: MathStyle::Inline,
            },
        });
    }

    /// Pairs the `\(...\)` and `\[...\]` delimiters within each paragraph and
    /// claims the formulas, rendering them like `$...$` and `$$...$$`.
    ///
    /// In CommonMark these are escaped punctuation, so the claim is narrower
    /// than for `$`: `\[...\]` is math only when it sits alone on its lines,
    /// the way LLMs and LaTeX write display math, which leaves the escaped
    /// brackets of `see \[1\]` (common in Pandoc and Notion output) as text.
    /// `\(...\)` may sit mid-line, since prose rarely escapes both
    /// parentheses, and tolerates padding like `$$`.
    fn claim_bracket_math(&mut self, delimiters: Vec<(Range<usize>, BracketMathDelimiter)>) {
        if delimiters.is_empty() {
            return;
        }
        let mut regions = self.prose_regions.clone();
        regions.extend(self.heading_regions.iter().cloned());
        regions.sort_by_key(|region| region.start);
        let region_of = |offset: usize| {
            let index = regions.partition_point(|region| region.start <= offset);
            index
                .checked_sub(1)
                .filter(|&index| regions[index].end > offset)
        };

        let mut open: Option<(Range<usize>, BracketMathDelimiter, usize)> = None;
        for (range, delimiter) in delimiters {
            let Some(region) = region_of(range.start) else {
                continue;
            };
            if open
                .as_ref()
                .is_some_and(|(_, _, opener_region)| *opener_region != region)
            {
                open = None;
            }
            match delimiter {
                // A mid-line `\[` is an escaped bracket, never an opener, so
                // it cannot hold the paragraph's later formulas hostage.
                BracketMathDelimiter::OpenDisplay if !self.starts_its_line(range.start) => {}
                // A second opener means the first was a stray escape, as in
                // `\(1) see \(x\)`; no formula contains its own opener.
                BracketMathDelimiter::OpenInline | BracketMathDelimiter::OpenDisplay => {
                    open = Some((range, delimiter, region));
                }
                BracketMathDelimiter::CloseInline | BracketMathDelimiter::CloseDisplay => {
                    let closes = open.as_ref().is_some_and(|(_, opener_kind, _)| {
                        matches!(
                            (opener_kind, delimiter),
                            (
                                BracketMathDelimiter::OpenInline,
                                BracketMathDelimiter::CloseInline
                            ) | (
                                BracketMathDelimiter::OpenDisplay,
                                BracketMathDelimiter::CloseDisplay
                            )
                        )
                    });
                    if closes && let Some((opener, opener_kind, _)) = open.take() {
                        self.claim_bracket_formula(
                            opener,
                            range,
                            opener_kind == BracketMathDelimiter::OpenDisplay,
                        );
                    }
                }
            }
        }
    }

    fn starts_its_line(&self, offset: usize) -> bool {
        self.text.get(..offset).is_some_and(|before| {
            before
                .rsplit('\n')
                .next()
                .is_none_or(|line| line.trim().is_empty())
        })
    }

    fn claim_bracket_formula(
        &mut self,
        open: Range<usize>,
        close: Range<usize>,
        display: bool,
    ) -> bool {
        let construct = open.start..close.end;
        let Some(source) = self.text.get(open.end..close.start) else {
            return false;
        };
        if source.trim().is_empty() {
            return false;
        }
        if display {
            if !self.range_is_alone_on_its_lines(construct.clone()) {
                return false;
            }
            let start_row = MultiBufferOffset(construct.start)
                .to_point(self.snapshot)
                .row;
            let end_row = MultiBufferOffset(construct.end).to_point(self.snapshot).row;
            self.push_block_rows(
                start_row,
                end_row,
                (end_row - start_row + 1).max(2),
                BlockRenderKind::Math {
                    source: source.to_string(),
                },
            );
        } else {
            self.inline.push(InlineMarker {
                range: self.anchor_range(construct.clone()),
                kind: InlineKind::Math {
                    source: SharedString::from(source.to_string()),
                    style: MathStyle::Inline,
                },
            });
        }
        self.code_spans.push(construct.clone());
        self.bracket_math.push(construct);
        true
    }

    fn bracket_math_overlap(&self, range: Range<usize>) -> BracketMathOverlap {
        let first = self
            .bracket_math
            .partition_point(|math| math.end <= range.start);
        let last = self
            .bracket_math
            .partition_point(|math| math.start < range.end);
        if first >= last {
            return BracketMathOverlap::Clear;
        }
        let (first_math, last_math) = (&self.bracket_math[first], &self.bracket_math[last - 1]);
        if first + 1 == last && first_math.start <= range.start && range.end <= first_math.end {
            BracketMathOverlap::Inside
        } else if first_math.start < range.start || last_math.end > range.end {
            BracketMathOverlap::Straddles
        } else {
            BracketMathOverlap::Clear
        }
    }

    /// Whether only whitespace shares the node's first and last lines with it.
    fn node_is_alone_on_its_lines(&self, node: tree_sitter::Node) -> bool {
        self.range_is_alone_on_its_lines(node.byte_range())
    }

    fn range_is_alone_on_its_lines(&self, range: Range<usize>) -> bool {
        let line_start = self.text[..range.start]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        let line_end = self.text[range.end..]
            .find('\n')
            .map_or(self.text.len(), |index| range.end + index);
        let before = self.text.get(line_start..range.start);
        let after = self.text.get(range.end..line_end);
        match (before, after) {
            (Some(before), Some(after)) => {
                before.chars().all(char::is_whitespace) && after.chars().all(char::is_whitespace)
            }
            _ => false,
        }
    }

    /// The row extent of a node, excluding a trailing newline that tree-sitter
    /// includes in block constructs.
    fn node_rows(&self, node: tree_sitter::Node) -> (u32, u32) {
        let start_row = node.start_position().row as u32;
        let mut end_row = node.end_position().row as u32;
        if node.end_position().column == 0 && end_row > start_row {
            end_row -= 1;
        }
        (start_row, end_row)
    }

    /// Remembers the heading block just pushed when it names the reference
    /// list. The last such heading wins, matching where a reference list
    /// sits in a manuscript.
    fn note_references_heading(&mut self, node: tree_sitter::Node) {
        let title = self
            .text
            .get(node.byte_range())
            .and_then(|text| text.lines().next())
            .map(plain_heading_text)
            .unwrap_or_default();
        if is_references_heading(&title)
            && let Some(block) = self.blocks.last()
        {
            self.references_heading = Some(block.range.clone());
        }
    }

    fn push_block_rows(
        &mut self,
        start_row: u32,
        end_row: u32,
        height_estimate: u32,
        kind: BlockRenderKind,
    ) {
        let start = Point::new(start_row, 0);
        let end = Point::new(end_row, self.snapshot.line_len(MultiBufferRow(end_row)));
        let line_start = self.snapshot.point_to_offset(start);
        let line_end = self.snapshot.point_to_offset(end);
        let first_line: String = self.snapshot.text_for_range(line_start..line_end).collect();
        let indent_columns = first_line
            .chars()
            .take_while(|character| character.is_whitespace())
            .map(|character| if character == '\t' { 4 } else { 1 })
            .sum();
        let range = self.snapshot.anchor_before(start)..self.snapshot.anchor_after(end);
        self.blocks.push(BlockMarker {
            range,
            height_estimate,
            kind,
            indent_columns,
        });
    }

    /// A run of Setext underlines can split one display formula across several inline trees.
    fn claim_math_across_underlines(
        &mut self,
        mut heading: tree_sitter::Node,
        delimiters: &[(Range<usize>, BracketMathDelimiter)],
    ) -> bool {
        let boundary = delimiters.partition_point(|(range, _)| range.start < heading.end_byte());
        let (before, after) = delimiters.split_at(boundary);
        let (
            Some((open, BracketMathDelimiter::OpenDisplay)),
            Some((close, BracketMathDelimiter::CloseDisplay)),
        ) = (before.last(), after.first())
        else {
            return false;
        };
        if open.start < heading.start_byte() {
            return false;
        }
        while let Some(next) = heading.next_named_sibling() {
            if next.start_position().row != heading.end_position().row {
                break;
            }
            match next.kind() {
                "setext_heading" if next.end_byte() <= close.start => heading = next,
                "paragraph" if close.end <= next.end_byte() => {
                    return self.claim_bracket_formula(open.clone(), close.clone(), true);
                }
                _ => break,
            }
        }
        false
    }

    fn push_table(&mut self, offsets: Range<MultiBufferOffset>, table: TableStructure) {
        let start = offsets.start.to_point(self.snapshot).row;
        let end = offsets.end.to_point(self.snapshot).row;
        // One textual table can contain several syntax nodes.
        if self.last_table_end_row.is_none_or(|last| start > last) {
            self.last_table_end_row = Some(end);
            self.push_block_rows(start, end, end - start + 2, BlockRenderKind::Table(table));
        }
    }

    fn recover_paragraph_tables(&mut self, paragraph: tree_sitter::Node) {
        // The block grammar sees an over-wide header as prose, before it recognizes inline math.
        let text = &self.text[paragraph.byte_range()];
        let mut lines = text.lines().zip(paragraph.start_position().row as u32..);
        while let Some((header, row)) = lines.next() {
            if self.last_table_end_row.is_some_and(|end| row <= end)
                || !header.contains('|')
                || !(header.contains('$') || header.contains(r"\("))
            {
                continue;
            }
            let mut following = lines.clone();
            let Some(alignments) = following
                .next()
                .and_then(|(line, _)| table_alignments(line))
            else {
                continue;
            };
            let body = following
                .take_while(|(line, _)| line.contains('|'))
                .map(|(_, row)| row);
            if let Some((range, table)) =
                parse_table_rows(self.snapshot, row, alignments, body, true)
            {
                self.push_table(range, table);
            }
        }
    }

    fn walk_block_layer(
        &mut self,
        root: tree_sitter::Node,
        delimiters: &[(Range<usize>, BracketMathDelimiter)],
    ) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "atx_heading" => {
                    self.heading_regions.extend(
                        (0..node.child_count())
                            .filter_map(|index| node.child(index))
                            .filter(|child| child.kind() == "inline")
                            .map(|child| child.byte_range()),
                    );
                    let (start_row, end_row) = self.node_rows(node);
                    let level = heading_level(node) as u8;
                    self.push_block_rows(start_row, end_row, 1, BlockRenderKind::Heading { level });
                    self.note_references_heading(node);
                }
                "setext_heading"
                    if self.bracket_math.last().is_some_and(|math| {
                        math.start <= node.start_byte() && node.end_byte() <= math.end
                    }) => {}
                "setext_heading" if self.claim_math_across_underlines(node, delimiters) => {
                    push_children(node, &mut stack);
                }
                "setext_heading" => {
                    let (start_row, end_row) = self.node_rows(node);
                    self.push_block_rows(start_row, end_row, 2, BlockRenderKind::Markdown);
                    self.note_references_heading(node);
                }
                "thematic_break" => {
                    let (start_row, end_row) = self.node_rows(node);
                    self.push_block_rows(start_row, end_row, 1, BlockRenderKind::Rule);
                }
                "paragraph" => {
                    self.recover_paragraph_tables(node);
                    push_children(node, &mut stack);
                }
                "pipe_table" => {
                    // Tree-sitter can end a table early at an all-empty row.
                    if let Some((range, table)) =
                        parse_table_at(self.snapshot, MultiBufferOffset(node.start_byte()))
                    {
                        self.push_table(range, table);
                    } else {
                        let (start, end) = self.node_rows(node);
                        self.push_block_rows(
                            start,
                            end,
                            end - start + 2,
                            BlockRenderKind::Markdown,
                        );
                    }
                }
                "fenced_code_block" => {
                    let (start_row, end_row) = self.node_rows(node);
                    self.push_block_rows(
                        start_row,
                        end_row,
                        end_row - start_row + 2,
                        BlockRenderKind::Markdown,
                    );
                }
                "minus_metadata" | "plus_metadata" => {
                    let (start_row, end_row) = self.node_rows(node);
                    // The card adds a "Properties" header and an "Add
                    // property" row beyond the property lines themselves.
                    self.push_block_rows(
                        start_row,
                        end_row,
                        end_row - start_row + 2,
                        BlockRenderKind::Frontmatter,
                    );
                }
                "html_block" => {
                    let (start_row, end_row) = self.node_rows(node);
                    self.push_block_rows(
                        start_row,
                        end_row,
                        end_row - start_row + 1,
                        BlockRenderKind::Markdown,
                    );
                }
                "block_quote" => {
                    let (start_row, end_row) = self.node_rows(node);
                    let header = self
                        .text
                        .get(node.byte_range())
                        .and_then(|text| text.lines().next())
                        .and_then(parse_callout_header);
                    let (kind, height) = match header {
                        Some((kind, title, collapse)) => (
                            BlockRenderKind::Callout {
                                kind,
                                title,
                                collapse,
                                syntax: CalloutSyntax::Quote,
                            },
                            // The same row count a plain block quote uses.
                            // A card looks taller than its source — padding,
                            // a title row — but its body is markdown, where
                            // consecutive quoted lines collapse into one
                            // wrapped paragraph, so it usually is not.
                            // Guessing high made every callout on screen
                            // need a resize round, and enough of them at
                            // once exhausted the editor's prepaint depth.
                            end_row - start_row + 1,
                        ),
                        None => (BlockRenderKind::Markdown, end_row - start_row + 1),
                    };
                    self.push_block_rows(start_row, end_row, height, kind);
                    push_children(node, &mut stack);
                }
                "link_reference_definition" => {
                    if let Some(text) = self.text.get(node.byte_range()) {
                        self.definitions.push(text.trim_end().to_string());
                    }
                    let trimmed_len = self
                        .text
                        .get(node.byte_range())
                        .map_or(0, |text| text.trim_end().len());
                    if trimmed_len > 0 {
                        let start = node.start_byte();
                        let range = self.anchor_range(start..start + trimmed_len);
                        self.definition_ranges.push(range);
                    }
                }
                "list_item" => {
                    self.list_item_markers(node);
                    push_children(node, &mut stack);
                }
                "inline" => self.prose_regions.push(node.byte_range()),
                _ => push_children(node, &mut stack),
            }
        }
    }

    fn list_item_markers(&mut self, node: tree_sitter::Node) {
        let mut list_marker = None;
        let mut task_marker = None;
        for index in 0..node.child_count() {
            let Some(child) = node.child(index) else {
                continue;
            };
            match child.kind() {
                "list_marker_minus" | "list_marker_plus" | "list_marker_star" => {
                    list_marker = Some(child);
                }
                "list_marker_dot" | "list_marker_parenthesis" => {
                    let Some(marker_text) = self.text.get(child.byte_range()) else {
                        continue;
                    };
                    let trimmed_len = marker_text.trim_end().len();
                    if trimmed_len > 0 {
                        let start = child.start_byte();
                        let range = self.anchor_range(start..start + trimmed_len);
                        self.ordered_markers.push(range);
                    }
                }
                "task_list_marker_checked" => task_marker = Some((child, true)),
                "task_list_marker_unchecked" => task_marker = Some((child, false)),
                _ => {}
            }
        }

        let Some(list_marker) = list_marker else {
            return;
        };

        if let Some((task_node, checked)) = task_marker {
            let range = list_marker.start_byte()..task_node.end_byte();
            let marker_range = self.anchor_range(task_node.byte_range());
            self.inline.push(InlineMarker {
                range: self.anchor_range(range),
                kind: InlineKind::Checkbox {
                    checked,
                    marker_range,
                },
            });
        } else {
            let Some(marker_text) = self.text.get(list_marker.byte_range()) else {
                return;
            };
            let trimmed_len = marker_text.trim_end().len();
            if trimmed_len == 0 {
                return;
            }
            let start = list_marker.start_byte();
            self.inline.push(InlineMarker {
                range: self.anchor_range(start..start + trimmed_len),
                kind: InlineKind::Bullet,
            });
        }
    }

    fn suppress_false_emphasis(&mut self, node: tree_sitter::Node) {
        // Nested markup (for example a link) has its own syntax capture.
        // Only suppress the parts that inherit the rejected emphasis.
        let mut start = node.start_byte();
        for child in node.named_children(&mut node.walk()) {
            if matches!(
                child.kind(),
                "emphasis_delimiter"
                    | "backslash_escape"
                    | "entity_reference"
                    | "numeric_character_reference"
                    | "hard_line_break"
            ) {
                continue;
            }
            if start < child.start_byte() {
                let range = self.anchor_range(start..child.start_byte());
                self.false_emphasis.push(range);
            }
            start = child.end_byte();
        }
        if start < node.end_byte() {
            let range = self.anchor_range(start..node.end_byte());
            self.false_emphasis.push(range);
        }
    }

    fn walk_inline_layer(&mut self, root: tree_sitter::Node) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match self.bracket_math_overlap(node.byte_range()) {
                BracketMathOverlap::Clear => {}
                BracketMathOverlap::Inside => continue,
                // Emphasis the grammar paired across a formula's edge, as in
                // `\( a*b \) and c*`, is not emphasis the reader wrote.
                BracketMathOverlap::Straddles => {
                    if matches!(
                        node.kind(),
                        "emphasis" | "strong_emphasis" | "strikethrough"
                    ) {
                        self.suppress_false_emphasis(node);
                    }
                    push_children(node, &mut stack);
                    continue;
                }
            }
            match node.kind() {
                "emphasis" | "strong_emphasis" | "strikethrough" => {
                    let range = self.anchor_range(node.byte_range());
                    match node.kind() {
                        "strikethrough" => self.strikethrough.push(range),
                        "emphasis" => self.italic.push(range),
                        _ => self.bold.push(range),
                    }
                    for index in 0..node.child_count() {
                        let Some(child) = node.child(index) else {
                            continue;
                        };
                        if child.kind() == "emphasis_delimiter" {
                            self.hide(child.byte_range(), node.byte_range());
                        }
                    }
                    push_children(node, &mut stack);
                }
                "latex_block" => {
                    self.latex(node);
                }
                "code_span" => {
                    self.code_spans.push(node.byte_range());
                    let mut content = node.byte_range();
                    for index in 0..node.child_count() {
                        let Some(child) = node.child(index) else {
                            continue;
                        };
                        if child.kind() == "code_span_delimiter" {
                            let delimiter = child.byte_range();
                            if delimiter.start == content.start {
                                content.start = delimiter.end;
                            } else {
                                content.end = content.end.min(delimiter.start);
                            }
                            self.hide(delimiter, node.byte_range());
                        }
                    }
                    if content.start < content.end {
                        let range = self.anchor_range(content);
                        self.code.push(range);
                    }
                }
                "inline_link" | "full_reference_link" | "collapsed_reference_link" => {
                    let mut open_bracket = None;
                    let mut close_bracket = None;
                    for index in 0..node.child_count() {
                        let Some(child) = node.child(index) else {
                            continue;
                        };
                        match child.kind() {
                            "[" if open_bracket.is_none() => open_bracket = Some(child),
                            "]" => close_bracket = Some(child),
                            _ => {}
                        }
                    }
                    // A standalone link wrapping an image renders as an image
                    // widget built from just the inner image markdown: the
                    // markdown renderer degrades a link-wrapped image to
                    // literal text (the preview pane has the same limit). The
                    // image sits under a `link_text` node, not directly under
                    // the link.
                    let wrapped_image = (0..node.child_count())
                        .filter_map(|index| node.child(index))
                        .find_map(|child| {
                            if child.kind() == "image" {
                                Some(child)
                            } else if child.kind() == "link_text" {
                                (0..child.child_count())
                                    .filter_map(|index| child.child(index))
                                    .find(|grandchild| grandchild.kind() == "image")
                            } else {
                                None
                            }
                        });
                    if let (Some(open), Some(close)) = (open_bracket, close_bracket)
                        && open.end_byte() < close.start_byte()
                    {
                        let range = self.anchor_range(open.end_byte()..close.start_byte());
                        self.link_text.push(range);
                    }
                    // A link with a destination and plain text becomes a
                    // click target that opens it. Link text carrying its own
                    // markup (`[**bold**](x)`) keeps the bracket-only
                    // concealment below, which renders that markup, since the
                    // click target draws its label as plain text.
                    let destination = (node.kind() == "inline_link" && wrapped_image.is_none())
                        .then(|| self.link_node_destination(node))
                        .flatten();
                    let plain_label = match (open_bracket, close_bracket) {
                        (Some(open), Some(close)) => self
                            .text
                            .get(open.end_byte()..close.start_byte())
                            .map(str::trim)
                            .filter(|label| {
                                !label.is_empty()
                                    && !label
                                        .contains(['*', '_', '`', '[', ']', '!', '<', '\\', '\n'])
                            }),
                        _ => None,
                    };
                    if let (Some(destination), Some(label)) = (destination, plain_label) {
                        self.inline.push(InlineMarker {
                            range: self.anchor_range(node.byte_range()),
                            kind: InlineKind::Link {
                                destination: LinkDestination::Markdown(SharedString::from(
                                    destination,
                                )),
                                label: SharedString::from(label.to_string()),
                            },
                        });
                        push_children(node, &mut stack);
                        continue;
                    }
                    if let Some(open) = open_bracket {
                        self.hide(open.byte_range(), node.byte_range());
                    }
                    if let Some(close) = close_bracket {
                        self.hide(close.start_byte()..node.end_byte(), node.byte_range());
                    }
                    if let Some(image_node) = wrapped_image
                        && self.is_alone_on_line(node)
                    {
                        let image_range = image_node.byte_range();
                        let range = self
                            .snapshot
                            .anchor_before(MultiBufferOffset(image_range.start))
                            ..self
                                .snapshot
                                .anchor_after(MultiBufferOffset(image_range.end));
                        let kind = self.image_kind(image_node);
                        self.blocks.push(BlockMarker {
                            range,
                            height_estimate: 8,
                            kind,
                            indent_columns: 0,
                        });
                    }
                    push_children(node, &mut stack);
                }
                "uri_autolink" | "email_autolink" => {
                    let range = node.byte_range();
                    if range.len() < 2 {
                        continue;
                    }
                    let inner = range.start + 1..range.end - 1;
                    match self.text.get(inner).map(str::trim) {
                        // `<https://..>` opens like any other link; the
                        // angle brackets are its only syntax.
                        Some(url) if node.kind() == "uri_autolink" && !url.is_empty() => {
                            self.inline.push(InlineMarker {
                                range: self.anchor_range(range),
                                kind: InlineKind::Link {
                                    destination: LinkDestination::Markdown(SharedString::from(
                                        url.to_string(),
                                    )),
                                    label: SharedString::from(url.to_string()),
                                },
                            });
                        }
                        _ => {
                            self.hide(range.start..range.start + 1, range.clone());
                            self.hide(range.end - 1..range.end, range);
                        }
                    }
                }
                "image" => {
                    // `![[...]]` is an Obsidian embed, not a markdown image;
                    // `embed_image_block` (via `scan_wikilinks`) renders it.
                    if self
                        .text
                        .get(node.byte_range())
                        .is_some_and(|text| text.starts_with("![["))
                    {
                        continue;
                    }
                    if self.is_alone_on_line(node) {
                        self.image_block(node);
                    } else if let Some(description) = (0..node.child_count())
                        .filter_map(|index| node.child(index))
                        .find(|child| child.kind() == "image_description")
                    {
                        // The image itself cannot render mid-line, but the
                        // alt text can: conceal `![` and `](url)` like links.
                        self.hide(
                            node.start_byte()..description.start_byte(),
                            node.byte_range(),
                        );
                        self.hide(description.end_byte()..node.end_byte(), node.byte_range());
                    }
                }
                _ => push_children(node, &mut stack),
            }
        }
    }

    /// Conceal Obsidian-style wikilinks: `[[Note]]`, `[[Note|alias]]`, and
    /// `[[Note#heading]]`. Zed's markdown grammar has no wikilink nodes, so
    /// this scans the prose regions directly, skipping code spans; embeds
    /// (`![[...]]`) are left raw.
    fn scan_wikilinks(&mut self) {
        let regions = std::mem::take(&mut self.prose_regions);
        for region in &regions {
            let Some(region_text) = self.text.get(region.clone()) else {
                continue;
            };
            let mut search_from = 0;
            while let Some(open_offset) = region_text[search_from..].find("[[") {
                let open = search_from + open_offset;
                let Some(close_offset) = region_text[open + 2..].find("]]") else {
                    break;
                };
                let close = open + 2 + close_offset;
                search_from = close + 2;

                let inner = &region_text[open + 2..close];
                if inner.is_empty() || inner.contains('\n') || inner.contains("[[") {
                    continue;
                }
                let is_embed = region_text[..open].ends_with('!');
                let start = region.start + open;
                let end = region.start + close + 2;
                if self
                    .code_spans
                    .iter()
                    .any(|span| span.start < end && start < span.end)
                {
                    continue;
                }
                if is_embed {
                    self.embed_block(start - 1, end, inner);
                    continue;
                }

                // `[[target|alias]]` shows only the alias. The link text is
                // also colored as a link for when the cursor reveals the raw
                // `[[..]]`.
                let (target, label, label_start) = match inner.find('|') {
                    Some(pipe) => (&inner[..pipe], &inner[pipe + 1..], start + 2 + pipe + 1),
                    None => (inner, inner, start + 2),
                };
                let range = self.anchor_range(label_start..end - 2);
                self.link_text.push(range);
                self.inline.push(InlineMarker {
                    range: self.anchor_range(start..end),
                    kind: InlineKind::Link {
                        destination: LinkDestination::Wikilink(SharedString::from(
                            target.trim().to_string(),
                        )),
                        label: SharedString::from(label.trim().to_string()),
                    },
                });
            }
        }
        self.prose_regions = regions;
    }

    /// Renders an Obsidian embed as a block widget when it is the only
    /// content on its line; inline embeds stay raw.
    ///
    /// A target that names an image (`![[photo.png]]`, with Obsidian's
    /// `![[photo.png|640]]` width syntax) becomes an image block, resolved
    /// like a regular markdown image destination — relative to the buffer's
    /// directory. Anything else is a note transclusion (`![[Some Note]]`,
    /// `![[Some Note#Part]]`), whose target is a note name resolved against
    /// the whole project rather than a path.
    fn embed_block(&mut self, embed_start: usize, embed_end: usize, inner: &str) {
        let row = self
            .snapshot
            .offset_to_point(MultiBufferOffset(embed_start))
            .row;
        let line_start = self.snapshot.point_to_offset(Point::new(row, 0));
        let line_end = self
            .snapshot
            .point_to_offset(Point::new(row, self.snapshot.line_len(MultiBufferRow(row))));
        let line_text: String = self.snapshot.text_for_range(line_start..line_end).collect();
        let embed_text = self.text.get(embed_start..embed_end).unwrap_or_default();
        if line_text.trim() != embed_text.trim() {
            return;
        }

        let (target, size) = match inner.split_once('|') {
            Some((target, size)) => (target.trim(), Some(size)),
            None => (inner.trim(), None),
        };
        let is_image = Path::new(target)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(is_image_extension);
        if is_image {
            let display_width = size
                .map(|size| {
                    size.chars()
                        .take_while(|character| character.is_ascii_digit())
                        .collect::<String>()
                })
                .and_then(|width| width.parse::<f32>().ok())
                .filter(|width| *width > 0.);
            self.push_block_rows(
                row,
                row,
                8,
                BlockRenderKind::Image {
                    display_width,
                    destination: Some(target.to_string()),
                    alt: String::new(),
                },
            );
            return;
        }

        let (target, section) = match target.split_once('#') {
            Some((target, section)) => (target.trim(), Some(section.trim().to_string())),
            None => (target, None),
        };
        // `![[#Heading]]`, an embed of the current note's own section, needs
        // no resolution and is not handled here.
        if target.is_empty() {
            return;
        }
        self.push_block_rows(
            row,
            row,
            6,
            BlockRenderKind::Embed {
                target: target.to_string(),
                section,
            },
        );
    }

    /// Conceal pandoc-style citations: `[@key]`, `[-@key]`, and citation
    /// groups like `[see @doe2020, p. 3; also @roe2021]`. The markdown
    /// grammar has no citation nodes (it parses `[@key]` as a shortcut
    /// link), so like wikilinks this scans the prose regions directly,
    /// skipping code spans. Brackets that are really links (`[@key](url)`,
    /// `[@key][label]`) are left to the link machinery, and brackets with no
    /// valid `@key` are left raw.
    fn scan_citations(&mut self) {
        let regions = std::mem::take(&mut self.prose_regions);
        for region in &regions {
            let Some(region_text) = self.text.get(region.clone()) else {
                continue;
            };
            let mut search_from = 0;
            // Every `[...]` span seen, kept or not, so the bare pass below
            // never claims a key inside a bracket construct (a rejected
            // group, a link label, a wikilink).
            let mut bracket_spans: Vec<Range<usize>> = Vec::new();
            while let Some(open_offset) = region_text[search_from..].find('[') {
                let open = search_from + open_offset;
                search_from = open + 1;
                let Some(close_offset) = region_text[open + 1..].find(']') else {
                    break;
                };
                let close = open + 1 + close_offset;
                bracket_spans.push(open..close + 1);
                let inner = &region_text[open + 1..close];
                if inner.is_empty() || inner.contains('\n') || inner.contains('[') {
                    continue;
                }
                // A preceding `[`, `!`, or `]` makes this bracket part of a
                // wikilink, image, or reference link's label instead.
                if matches!(
                    region_text[..open].chars().last(),
                    Some('[') | Some('!') | Some(']')
                ) {
                    continue;
                }
                // `[...](url)` and `[...][label]` are links, not citations.
                if matches!(
                    region_text[close + 1..].chars().next(),
                    Some('(') | Some('[')
                ) {
                    continue;
                }
                let keys = citation_keys(inner);
                if keys.is_empty() {
                    continue;
                }
                // `[@fig-a; @fig-b]` and the rare mix with a real citation
                // are left as written rather than half-rendered.
                if self.quarto
                    && keys
                        .iter()
                        .any(|key| is_quarto_cross_reference(&inner[key.start + 1..key.end]))
                {
                    continue;
                }
                let start = region.start + open;
                let end = region.start + close + 1;
                if self
                    .code_spans
                    .iter()
                    .any(|span| span.start < end && start < span.end)
                {
                    continue;
                }

                let reveal = start..end;
                self.hide(start..start + 1, reveal.clone());
                self.hide(end - 1..end, reveal);
                self.citation_groups.push(self.anchor_range(start..end));
                for key in keys {
                    let range = self.anchor_range(start + 1 + key.start..start + 1 + key.end);
                    self.citations.push(range);
                }
                search_from = close + 1;
            }

            // Pandoc also allows in-text citations with no brackets
            // (`@hayashi2003 argues`), which is what accepting a bare `@`
            // completion produces. `citation_keys`'s boundary rules already
            // reject an email's or URL's infix `@`.
            for key in citation_keys(region_text) {
                if self.quarto && is_quarto_cross_reference(&region_text[key.start + 1..key.end]) {
                    continue;
                }
                if bracket_spans
                    .iter()
                    .any(|span| span.start < key.end && key.start < span.end)
                {
                    continue;
                }
                let start = region.start + key.start;
                let end = region.start + key.end;
                if self
                    .code_spans
                    .iter()
                    .any(|span| span.start < end && start < span.end)
                {
                    continue;
                }
                self.bare_citations.push(self.anchor_range(start..end));
            }
        }
        self.prose_regions = regions;
    }

    /// Conceal footnote references (`[^label]`), rendering each as a raised
    /// chip carrying the label. The markdown grammar has no footnote nodes, so
    /// like wikilinks this scans the prose regions directly, skipping code
    /// spans.
    ///
    /// A definition (`[^label]: text` at the start of a line) is not a
    /// reference: concealing its marker would leave a bare paragraph with no
    /// sign of which footnote it defines, so it recedes like a link reference
    /// definition instead of disappearing.
    fn scan_footnotes(&mut self) {
        let regions = std::mem::take(&mut self.prose_regions);
        for region in &regions {
            let Some(region_text) = self.text.get(region.clone()) else {
                continue;
            };
            let mut search_from = 0;
            while let Some(open_offset) = region_text[search_from..].find("[^") {
                let open = search_from + open_offset;
                search_from = open + 2;
                let Some(close_offset) = region_text[open + 2..].find(']') else {
                    break;
                };
                let close = open + 2 + close_offset;
                let label = &region_text[open + 2..close];
                if label.is_empty() || label.contains(char::is_whitespace) || label.contains('[') {
                    continue;
                }
                let start = region.start + open;
                let end = region.start + close + 1;
                if self
                    .code_spans
                    .iter()
                    .any(|span| span.start < end && start < span.end)
                {
                    continue;
                }
                search_from = close + 1;

                let line_start = self.text[..start].rfind('\n').map_or(0, |index| index + 1);
                let is_definition = self.text[line_start..start]
                    .chars()
                    .all(char::is_whitespace)
                    && self.text[end..].starts_with(':');
                if is_definition {
                    let range = self.anchor_range(start..end + 1);
                    self.definition_ranges.push(range);
                    continue;
                }

                let range = self.anchor_range(start..end);
                self.inline.push(InlineMarker {
                    range,
                    kind: InlineKind::Footnote {
                        label: SharedString::from(label.to_string()),
                    },
                });
            }
        }
        self.prose_regions = regions;
    }

    /// Conceal Obsidian's `==highlight==` marks, leaving the body painted with
    /// a highlighter background. The markdown grammar has no highlight node,
    /// so like wikilinks this scans the prose regions directly, skipping code
    /// spans.
    fn scan_highlights(&mut self) {
        let regions = std::mem::take(&mut self.prose_regions);
        for region in &regions {
            let Some(region_text) = self.text.get(region.clone()) else {
                continue;
            };
            let mut search_from = 0;
            while let Some(open_offset) = region_text[search_from..].find("==") {
                let open = search_from + open_offset;
                search_from = open + 2;
                let Some(close_offset) = region_text[open + 2..].find("==") else {
                    break;
                };
                let close = open + 2 + close_offset;
                let inner = &region_text[open + 2..close];
                // Delimiters bind tightly, as emphasis does: without this,
                // prose comparing two values ("a == b == c") reads as a mark.
                if inner.is_empty()
                    || inner.contains('\n')
                    || inner.starts_with(char::is_whitespace)
                    || inner.ends_with(char::is_whitespace)
                {
                    continue;
                }
                let start = region.start + open;
                let end = region.start + close + 2;
                if self
                    .code_spans
                    .iter()
                    .any(|span| span.start < end && start < span.end)
                {
                    continue;
                }
                search_from = close + 2;

                let reveal = start..end;
                let (color, emoji_length) = highlight_color(inner).unwrap_or_default();
                let body_start = start + 2 + emoji_length;
                self.hide(start..body_start, reveal.clone());
                self.hide(end - 2..end, reveal);
                let range = self.anchor_range(body_start..end - 2);
                match color {
                    Some(color) => self.colored_highlights[color].push(range),
                    None => self.highlights.push(range),
                }
            }
        }
        self.prose_regions = regions;
    }

    /// Style Obsidian tags (`#tag`, `#area/topic`) as chips. A tag is the one
    /// inline construct with no syntax to hide — the `#` is part of its name —
    /// so it is only highlighted.
    ///
    /// A heading can never be mistaken for a tag: `walk_block_layer` claims
    /// `atx_heading` without descending into it, so a heading's text never
    /// becomes a prose region in the first place.
    /// Quarto's fenced-div callouts. The grammar has no fenced divs and reads
    /// the fences as paragraph text, so the callout's block claims their
    /// rows itself; as the outermost block it absorbs whatever the grammar
    /// found inside, the way an Obsidian callout absorbs its quote.
    fn scan_quarto_callouts(&mut self) {
        let source = self.text;
        let lines: Vec<&str> = source.split('\n').collect();
        let mut first_row = 0;
        if lines.first().map(|line| line.trim_end()) == Some("---")
            && let Some(end) = lines
                .iter()
                .skip(1)
                .position(|line| matches!(line.trim_end(), "---" | "..."))
        {
            first_row = end + 2;
        }
        let mut code_fence: Option<(char, usize)> = None;
        let mut open_divs: Vec<(usize, Option<QuartoCallout>)> = Vec::new();
        for (row, line) in lines.iter().enumerate().skip(first_row) {
            let trimmed = line.trim_start();
            let fence_run = |fence: char| trimmed.len() - trimmed.trim_start_matches(fence).len();
            if let Some((fence, length)) = code_fence {
                let run = fence_run(fence);
                if run >= length && trimmed[run..].trim().is_empty() {
                    code_fence = None;
                }
                continue;
            }
            if let Some(fence) = trimmed
                .chars()
                .next()
                .filter(|first| matches!(first, '`' | '~'))
                && fence_run(fence) >= 3
            {
                code_fence = Some((fence, fence_run(fence)));
                continue;
            }
            if is_quarto_div_closer(line) {
                if let Some((open_row, Some(callout))) = open_divs.pop() {
                    let body = lines.get(open_row + 1..row).unwrap_or_default();
                    self.push_quarto_callout(open_row, row, callout, body);
                }
                continue;
            }
            if let Some(div) = parse_quarto_div_opener(line) {
                open_divs.push((row, div));
            }
        }
    }

    fn push_quarto_callout(
        &mut self,
        open_row: usize,
        close_row: usize,
        callout: QuartoCallout,
        body: &[&str],
    ) {
        let (title, title_from_heading) = match callout.title {
            Some(title) => (title, false),
            None => match quarto_heading_title(body.iter().copied()) {
                Some(title) => (title, true),
                None => {
                    let mut name = callout.name.chars();
                    let title = name
                        .next()
                        .map(|first| first.to_uppercase().chain(name).collect())
                        .unwrap_or_default();
                    (title, false)
                }
            },
        };
        let (Ok(open_row), Ok(close_row)) = (u32::try_from(open_row), u32::try_from(close_row))
        else {
            return;
        };
        self.push_block_rows(
            open_row,
            close_row,
            close_row - open_row + 1,
            BlockRenderKind::Callout {
                kind: callout.kind,
                title,
                collapse: callout.collapse,
                syntax: CalloutSyntax::QuartoDiv { title_from_heading },
            },
        );
    }

    /// Hides Quarto's attribute blocks (`{#sec-intro}`), each revealed when
    /// the selection touches it, like the other syntax live preview hides.
    fn scan_quarto_attributes(&mut self) {
        let source = self.text;
        let regions: Vec<Range<usize>> = self
            .prose_regions
            .iter()
            .chain(&self.heading_regions)
            .cloned()
            .collect();
        for region in regions {
            let Some(text) = source.get(region.clone()) else {
                continue;
            };
            for span in quarto_attribute_spans(text) {
                let range = region.start + span.start..region.start + span.end;
                if self
                    .code_spans
                    .iter()
                    .chain(&self.bracket_math)
                    .any(|other| other.start < range.end && range.start < other.end)
                {
                    continue;
                }
                self.hide(range.clone(), range);
            }
        }
    }

    fn scan_tags(&mut self) {
        let regions = std::mem::take(&mut self.prose_regions);
        for region in &regions {
            let Some(region_text) = self.text.get(region.clone()) else {
                continue;
            };
            for (hash, _) in region_text.match_indices('#') {
                let Some(body) = tag_at(region_text, hash) else {
                    continue;
                };
                let start = region.start + hash;
                let end = start + 1 + body.len();
                if self
                    .code_spans
                    .iter()
                    .any(|span| span.start < end && start < span.end)
                {
                    continue;
                }
                let range = self.anchor_range(start..end);
                self.tags.push(range);
            }
        }
        self.prose_regions = regions;
    }

    /// Whether this single-line node is the only content on its line.
    fn is_alone_on_line(&self, node: tree_sitter::Node) -> bool {
        if node.start_position().row != node.end_position().row {
            return false;
        }
        let row = node.start_position().row as u32;
        let line_start = self.snapshot.point_to_offset(Point::new(row, 0));
        let line_end = self
            .snapshot
            .point_to_offset(Point::new(row, self.snapshot.line_len(MultiBufferRow(row))));
        let line_text: String = self.snapshot.text_for_range(line_start..line_end).collect();
        self.text
            .get(node.byte_range())
            .is_some_and(|node_text| line_text.trim() == node_text.trim())
    }

    /// Obsidian's image size syntax: `![alt|640](p)` or `![alt|640x480](p)`.
    fn image_display_width(&self, image_node: tree_sitter::Node) -> Option<f32> {
        let (_, size) = self.image_alt(image_node)?.rsplit_once('|')?;
        let width: String = size.chars().take_while(|c| c.is_ascii_digit()).collect();
        width.parse::<f32>().ok().filter(|width| *width > 0.)
    }

    fn image_alt(&self, image_node: tree_sitter::Node) -> Option<&str> {
        let description = (0..image_node.child_count())
            .filter_map(|index| image_node.child(index))
            .find(|child| child.kind() == "image_description")?;
        self.text.get(description.byte_range())
    }

    /// A link's destination, or `None` for a link without one (`[text]()`).
    fn link_node_destination(&self, link_node: tree_sitter::Node) -> Option<String> {
        self.destination(link_node)
            .filter(|destination| !destination.trim().is_empty())
    }

    fn image_destination(&self, image_node: tree_sitter::Node) -> Option<String> {
        self.destination(image_node)
    }

    fn destination(&self, node: tree_sitter::Node) -> Option<String> {
        let destination = (0..node.child_count())
            .filter_map(|index| node.child(index))
            .find(|child| child.kind() == "link_destination")?;
        self.text
            .get(destination.byte_range())
            .map(|source| parse_link_destination(source.trim()))
    }

    fn image_kind(&self, image_node: tree_sitter::Node) -> BlockRenderKind {
        let alt = self
            .image_alt(image_node)
            .map(|alt| alt.rsplit_once('|').map_or(alt, |(base, _)| base))
            .unwrap_or_default()
            .to_string();
        BlockRenderKind::Image {
            display_width: self.image_display_width(image_node),
            destination: self.image_destination(image_node),
            alt,
        }
    }

    /// Renders an image as a block widget when it is the only content on its
    /// line; inline images are left as raw markdown.
    fn image_block(&mut self, node: tree_sitter::Node) {
        if self.is_alone_on_line(node) {
            let row = node.start_position().row as u32;
            let kind = self.image_kind(node);
            self.push_block_rows(row, row, 8, kind);
        }
    }
}

/// Byte ranges (relative to a citation group's inner text, `@` included) of
/// the valid pandoc citation keys it contains. An `@` only starts a key at an
/// item boundary — the group start, after whitespace, `;`, or a `-` (author
/// suppression) — so an email address in brackets does not read as a
/// citation. Key syntax follows pandoc: a leading alphanumeric or `_`, then
/// alphanumerics with internal punctuation.
fn citation_keys(inner: &str) -> Vec<Range<usize>> {
    let mut keys = Vec::new();
    for (at, _) in inner.match_indices('@') {
        let boundary = match inner[..at].chars().last() {
            None => true,
            Some(character) => character.is_whitespace() || character == ';' || character == '-',
        };
        if !boundary {
            continue;
        }
        let after = &inner[at + 1..];
        let mut length = 0;
        for character in after.chars() {
            let internal_punctuation = matches!(
                character,
                ':' | '.' | '#' | '$' | '%' | '&' | '-' | '+' | '?' | '<' | '>' | '~' | '/'
            );
            if character.is_ascii_alphanumeric() || character == '_' || internal_punctuation {
                length += character.len_utf8();
            } else {
                break;
            }
        }
        // Punctuation is only valid inside a key, not at its edges.
        let key = after[..length].trim_end_matches(|character: char| {
            !(character.is_ascii_alphanumeric() || character == '_')
        });
        if key.is_empty()
            || !key
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            continue;
        }
        keys.push(at..at + 1 + key.len());
    }
    keys
}

/// The name of the tag whose `#` is at `hash`, if that is a tag at all.
fn tag_at(text: &str, hash: usize) -> Option<&str> {
    // A tag has to open a word. This is what keeps a URL fragment
    // (`example.com/#top`) and a wikilink's heading target
    // (`[[Note#section]]`) from reading as tags.
    let opens_word = text[..hash]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    if !opens_word {
        return None;
    }
    let rest = &text[hash + 1..];
    let end = rest
        .find(|character: char| {
            !(character.is_alphanumeric() || matches!(character, '_' | '-' | '/'))
        })
        .unwrap_or(rest.len());
    // Trailing separators belong to the prose, not the tag.
    let body = rest[..end].trim_end_matches(['-', '/']);
    // `#1` is an issue reference or a heading level; Obsidian likewise
    // requires at least one non-numeric character.
    (!body.chars().all(char::is_numeric)).then_some(body)
}

/// Parses a callout's header line — `> [!type]`, `> [!type] Title`, with an
/// optional `+`/`-` collapse suffix on the type — into its kind, title, and
/// initial collapsed state. Returns `None` for an ordinary block quote, which
/// keeps rendering as one.
fn parse_callout_header(line: &str) -> Option<(CalloutKind, String, Option<bool>)> {
    let rest = line.trim_start().strip_prefix('>')?.trim_start();
    let (name, after) = rest.strip_prefix("[!")?.split_once(']')?;
    // The fold character sits immediately after the `]`, so a title that
    // merely opens with a dash (`> [!note] - like this`) is left alone.
    let (collapse, title) = match after.strip_prefix('+') {
        Some(title) => (Some(false), title),
        None => match after.strip_prefix('-') {
            Some(title) => (Some(true), title),
            None => (None, after),
        },
    };
    let name = name.trim();
    // A type is one word. Without this, an ordinary quote that happens to
    // open with a bracketed aside would be claimed as a callout.
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let kind = CalloutKind::from_name(name);
    let title = title.trim();
    let title = if title.is_empty() {
        kind.default_title().to_string()
    } else {
        title.to_string()
    };
    Some((kind, title, collapse))
}

/// A callout's body: the block quote's `>` prefixes stripped, and its header
/// line dropped, leaving markdown a widget can render. Lines with no `>` pass
/// through unchanged, which is what carries the reference definitions
/// `apply_decorations` appends past the quote's own text.
fn callout_body(source: &str) -> String {
    source
        .lines()
        .skip(1)
        .map(|line| {
            let trimmed = line.trim_start();
            match trimmed.strip_prefix('>') {
                Some(rest) => rest.strip_prefix(' ').unwrap_or(rest),
                None => line,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A Quarto callout's opening fence, read from its attributes.
#[derive(Debug, PartialEq)]
struct QuartoCallout {
    kind: CalloutKind,
    /// The `callout-` type as written, which is also its default title.
    name: String,
    title: Option<String>,
    collapse: Option<bool>,
}

/// Reads a Pandoc fenced div's opening line: `::: {.callout-note
/// title="…"}`, or the bare-class shorthand `::: callout-note`. `None` when
/// the line opens no div; `Some(None)` for a div that is not a callout,
/// which still has to be tracked so its closing fence pairs correctly.
fn parse_quarto_div_opener(line: &str) -> Option<Option<QuartoCallout>> {
    let line = line.trim_end();
    let colons = line.len() - line.trim_start_matches(':').len();
    if colons < 3 {
        return None;
    }
    let rest = line[colons..].trim().trim_end_matches(':').trim_end();
    if rest.is_empty() {
        return None;
    }
    let attributes = match rest
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    {
        Some(inner) => quarto_attribute_tokens(inner),
        None if !rest.contains(char::is_whitespace) => vec![format!(".{rest}")],
        None => return None,
    };
    let mut name = None;
    let mut title = None;
    let mut collapse = None;
    for token in &attributes {
        if let Some(class) = token.strip_prefix('.') {
            if let Some(kind) = class.strip_prefix("callout-")
                && !kind.is_empty()
            {
                name = Some(kind.to_string());
            }
        } else if let Some((key, value)) = token.split_once('=') {
            let value = value.trim_matches(['"', '\'']);
            match key {
                "title" => title = Some(value.to_string()),
                "collapse" => collapse = Some(value == "true"),
                _ => {}
            }
        }
    }
    Some(name.map(|name| QuartoCallout {
        kind: CalloutKind::from_quarto_name(&name),
        name,
        title,
        collapse,
    }))
}

/// Splits a Pandoc attribute block's inside on whitespace, keeping quoted
/// values (`title="Two words"`) whole.
fn quarto_attribute_tokens(inner: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for character in inner.chars() {
        match quote {
            Some(open) if character == open => {
                quote = None;
                current.push(character);
            }
            Some(_) => current.push(character),
            None if character == '"' || character == '\'' => {
                quote = Some(character);
                current.push(character);
            }
            None if character.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(character),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_quarto_div_closer(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && line.chars().all(|character| character == ':')
}

/// The title Quarto would show for a callout with no `title=`: the text of a
/// heading that opens its body.
fn quarto_heading_title<'a>(body_lines: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let first = body_lines
        .into_iter()
        .find(|line| !line.trim().is_empty())?
        .trim_start();
    first
        .starts_with('#')
        .then(|| plain_heading_text(first))
        .filter(|title| !title.is_empty())
}

/// A Quarto callout's body: the lines between its fences, without the
/// heading Quarto lifted into the title. Lines after the closing fence pass
/// through, which carries the reference definitions `apply_decorations`
/// appends.
fn quarto_callout_body(source: &str, title_from_heading: bool) -> String {
    let mut lines: Vec<&str> = source.lines().skip(1).collect();
    if let Some(closer) = lines.iter().rposition(|line| is_quarto_div_closer(line)) {
        lines.remove(closer);
    }
    if title_from_heading
        && let Some(heading) = lines.iter().position(|line| !line.trim().is_empty())
    {
        lines.remove(heading);
    }
    lines.join("\n")
}

/// Pandoc attribute blocks a Quarto document attaches to what precedes them
/// — `{#sec-intro}` after a heading, `{#tbl-ratios}` after a table caption,
/// `{width=50%}` after an image, `{.smallcaps}` after a bracketed span — as
/// byte ranges in `text`, including any spaces that set a trailing one off.
/// An attribute block either sits right after a `)` or `]`, or ends its
/// line; braces anywhere else (LaTeX, prose) are left alone.
fn quarto_attribute_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    for (open, _) in text.match_indices('{') {
        let after = &text[open + 1..];
        let opens_attributes = match after.chars().next() {
            Some('#') | Some('.') => after
                .chars()
                .nth(1)
                .is_some_and(|character| character.is_alphabetic() || character == '_'),
            Some(character) if character.is_alphabetic() => {
                let key_length = after
                    .find(|character: char| {
                        !(character.is_alphanumeric() || character == '-' || character == '_')
                    })
                    .unwrap_or(after.len());
                after[key_length..].starts_with('=')
            }
            _ => false,
        };
        if !opens_attributes {
            continue;
        }
        let Some(close_offset) = after.find(['}', '{', '\n']) else {
            continue;
        };
        if !after[close_offset..].starts_with('}') {
            continue;
        }
        let close = open + 1 + close_offset;
        // A div fence's attributes are the fence itself; hidden, a
        // `::: {.column-margin}` would read as a closing `:::`.
        let line_start = text[..open].rfind('\n').map_or(0, |newline| newline + 1);
        if text[line_start..].trim_start().starts_with(":::") {
            continue;
        }
        let before = text[..open].chars().last();
        match before {
            Some(')') | Some(']') => spans.push(open..close + 1),
            None | Some(' ') | Some('\t') => {
                let rest_of_line = text[close + 1..].split('\n').next().unwrap_or("");
                if !rest_of_line.trim().is_empty() {
                    continue;
                }
                let start = text[..open].trim_end_matches([' ', '\t']).len();
                spans.push(start..close + 1);
            }
            _ => {}
        }
    }
    spans
}

/// Flips a callout between expanded and collapsed, recording the choice on
/// the addon so it survives the redraw and overrides the `+`/`-` the syntax
/// asked for.
fn toggle_callout(
    editor: &WeakEntity<Editor>,
    range: &Range<Anchor>,
    collapsed: bool,
    cx: &mut App,
) {
    editor
        .update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let start = range.start.to_offset(&snapshot);
            if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                addon
                    .callout_collapse
                    .retain(|(existing, _)| existing.start.to_offset(&snapshot) != start);
                addon.callout_collapse.push((range.clone(), !collapsed));
            }
            recompute(editor, cx);
        })
        .log_err();
}

fn push_children<'a>(node: tree_sitter::Node<'a>, stack: &mut Vec<tree_sitter::Node<'a>>) {
    for index in (0..node.child_count()).rev() {
        if let Some(child) = node.child(index) {
            stack.push(child);
        }
    }
}

/// A heading line's plain title: `## References ##` → `References`.
fn plain_heading_text(line: &str) -> String {
    line.trim()
        .trim_start_matches('#')
        .trim_end_matches('#')
        .trim()
        .to_string()
}

fn is_references_heading(title: &str) -> bool {
    matches!(
        title.trim().to_ascii_lowercase().as_str(),
        "references" | "bibliography" | "works cited" | "reference list"
    )
}

/// Renders the note's citations in its CSL style (the frontmatter `csl:`
/// key, else APA): every group whose keys all resolve becomes a concealed
/// span drawn as the in-text form, and the reference-list heading, when the
/// note has one, becomes a block that also lists the cited works. One pass
/// renders both so numbered styles agree between marks and list.
fn attach_citation_rendering(markers: &mut MarkerSet, editor: &Editor, cx: &mut App) {
    if markers.citation_groups.is_empty() && markers.bare_citations.is_empty() {
        return;
    }
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let head_end = MultiBufferOffset(snapshot.len().0.min(FRONTMATTER_SCAN_BYTES));
    let head: String = snapshot
        .text_for_range(MultiBufferOffset(0)..head_end)
        .collect();
    let source = citations::document_style_source(&head);
    let search_dirs = editor
        .buffer()
        .read(cx)
        .as_singleton()
        .map(|buffer| citations::style_search_dirs(buffer.read(cx), cx))
        .unwrap_or_default();
    let Some(fs) = editor
        .project()
        .map(|project| project.read(cx).fs().clone())
    else {
        return;
    };
    let Some(resolved) = citations::resolve_style(source.as_ref(), &search_dirs, fs, cx) else {
        return;
    };
    let style = resolved.style;
    let style_problem = resolved.problem;
    let bibliography = Bibliography::global(cx);
    let bibliography = bibliography.read(cx);

    // Every group in document order, bracketed and bare alike.
    let mut groups: Vec<(Range<Anchor>, bool)> = markers
        .citation_groups
        .iter()
        .map(|range| (range.clone(), true))
        .chain(
            markers
                .bare_citations
                .iter()
                .map(|range| (range.clone(), false)),
        )
        .collect();
    groups.sort_by_key(|(range, _)| range.start.to_offset(&snapshot));

    // A group renders when its keys all resolve and its syntax has a slot in
    // the renderer; otherwise its chips stay as they are.
    let parsed: Vec<(Range<Anchor>, Option<Vec<citation_group::Item>>)> = groups
        .into_iter()
        .map(|(range, bracketed)| {
            let text: String = snapshot.text_for_range(range.clone()).collect();
            let items = citation_group::parse(&text, bracketed).filter(|items| {
                items
                    .iter()
                    .all(|item| bibliography.entry_for_rendering(&item.key).is_some())
            });
            (range, items)
        })
        .collect();
    let cite_groups: Vec<Vec<citations::CiteItem<'_>>> = parsed
        .iter()
        .filter_map(|(_, items)| items.as_ref())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(citations::CiteItem {
                        entry: bibliography.entry_for_rendering(&item.key)?,
                        locator: item.locator.clone(),
                        form: item.form,
                    })
                })
                .collect()
        })
        .collect();
    if cite_groups.is_empty() {
        return;
    }
    let rendered = citations::render_document(&cite_groups, &style);

    let mut rendered_citations = rendered.citations.into_iter();
    for (range, items) in &parsed {
        if items.is_none() {
            continue;
        }
        let Some(text) = rendered_citations.next() else {
            break;
        };
        let start = range.start.to_offset(&snapshot);
        let end = range.end.to_offset(&snapshot);
        // The group's own bracket concealments would nest inside this one.
        markers.inline.retain(|marker| {
            let marker_start = marker.range.start.to_offset(&snapshot);
            let marker_end = marker.range.end.to_offset(&snapshot);
            !(start <= marker_start && marker_end <= end)
        });
        markers.inline.push(InlineMarker {
            range: range.clone(),
            kind: InlineKind::Citation {
                rendered: SharedString::from(text),
            },
        });
    }

    let Some(heading) = markers.references_heading.clone() else {
        return;
    };
    if rendered.bibliography.is_empty() {
        return;
    }
    let items = rendered
        .bibliography
        .into_iter()
        .map(|(key, text)| (SharedString::from(key), SharedString::from(text)))
        .collect::<Vec<_>>();
    let note = style_problem.map(|problem| ReferencesNote {
        text: SharedString::from(problem.message),
        link_label: SharedString::from(problem.link_label),
        url: SharedString::from(problem.url),
    });
    if let Some(marker) = markers
        .blocks
        .iter_mut()
        .find(|block| block.range == heading)
    {
        marker.height_estimate = 2 + items.len() as u32 * 3 + u32::from(note.is_some());
        marker.kind = BlockRenderKind::References { items, note };
    }
}

/// Reading a pandoc citation group into its items.
mod citation_group {
    pub struct Item {
        pub key: String,
        pub locator: Option<(citations::Locator, String)>,
        pub form: citations::CiteForm,
    }

    /// `[@a, p. 3; -@b]` or a bare `@a`. `None` when any part is not
    /// `[-]@key[, locator]`, e.g. a prefix like `[see @a]`, which the
    /// renderer has no slot for.
    pub fn parse(text: &str, bracketed: bool) -> Option<Vec<Item>> {
        let inner = if bracketed {
            text.strip_prefix('[')?.strip_suffix(']')?
        } else {
            text
        };
        let mut items = Vec::new();
        for part in inner.split(';') {
            let part = part.trim();
            let (form, rest) = match part.strip_prefix('-') {
                Some(rest) => (citations::CiteForm::YearOnly, rest),
                None if bracketed => (citations::CiteForm::Normal, part),
                None => (citations::CiteForm::Prose, part),
            };
            let rest = rest.strip_prefix('@')?;
            let key_end = rest
                .find(|character: char| {
                    !(character.is_ascii_alphanumeric()
                        || matches!(
                            character,
                            '_' | ':'
                                | '.'
                                | '#'
                                | '$'
                                | '%'
                                | '&'
                                | '-'
                                | '+'
                                | '?'
                                | '<'
                                | '>'
                                | '~'
                                | '/'
                        ))
                })
                .unwrap_or(rest.len());
            let key = rest[..key_end].trim_end_matches([
                ':', '.', '#', '$', '%', '&', '+', '?', '<', '>', '~', '/', '-',
            ]);
            if key.is_empty() {
                return None;
            }
            let locator = match citations::parse_cite_suffix(&rest[key.len()..]) {
                citations::CiteSuffix::None => None,
                citations::CiteSuffix::Locator(kind, value) => Some((kind, value)),
                citations::CiteSuffix::Unsupported => return None,
            };
            items.push(Item {
                key: key.to_string(),
                locator,
                form,
            });
        }
        (!items.is_empty()).then_some(items)
    }
}

/// How much of the buffer's head is scanned for a frontmatter `csl:` key.
const FRONTMATTER_SCAN_BYTES: usize = 4096;

fn heading_level(node: tree_sitter::Node) -> u32 {
    for index in 0..node.child_count() {
        if let Some(child) = node.child(index) {
            match child.kind() {
                "atx_h1_marker" => return 1,
                "atx_h2_marker" => return 2,
                "atx_h3_marker" => return 3,
                "atx_h4_marker" => return 4,
                "atx_h5_marker" => return 5,
                "atx_h6_marker" => return 6,
                _ => {}
            }
        }
    }
    6
}

mod diagram_tab;

#[cfg(test)]
mod tests;
