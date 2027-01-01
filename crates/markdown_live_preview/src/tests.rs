use super::*;
use editor::test::editor_test_context::EditorTestContext;
use gpui::{Modifiers, TestAppContext, UpdateGlobal as _};
use language::{Language, LanguageConfig};
use settings::SettingsStore;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex},
};
use workspace::searchable::{SearchToken, SearchableItem as _};

fn init_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        zlog::init_test();
        let settings = SettingsStore::test(cx);
        cx.set_global(settings);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        editor::init(cx);
        crate::init(cx);
    });
}

fn markdown_inline_lang() -> Arc<Language> {
    Arc::new(
        Language::new(
            LanguageConfig {
                name: "Markdown-Inline".into(),
                hidden: true,
                ..LanguageConfig::default()
            },
            Some(tree_sitter_md::INLINE_LANGUAGE.into()),
        )
        .with_highlights_query(include_str!(
            "../../grammars/src/markdown-inline/highlights.scm"
        ))
        .expect("valid Markdown inline highlight query"),
    )
}

async fn markdown_test_context(cx: &mut TestAppContext) -> EditorTestContext {
    init_test(cx);
    let mut cx = EditorTestContext::new(cx).await;
    let registry = cx.language_registry();
    let markdown = language::markdown_lang();
    registry.add(markdown.clone());
    registry.add(markdown_inline_lang());
    cx.update_buffer(|buffer, cx| {
        buffer.set_language(Some(markdown), cx);
    });
    cx.executor().run_until_parked();
    cx
}

#[test]
fn test_heading_typography_defaults_and_overrides() {
    let defaults =
        MarkdownLivePreviewSettings::from_settings(&settings::SettingsContent::default());
    assert_eq!(defaults.heading_styles.h1.font_size, 1.75);
    assert_eq!(defaults.heading_styles.h1.font_weight, FontWeight::SEMIBOLD);

    let mut content = settings::SettingsContent::default();
    content.markdown_live_preview = Some(settings::MarkdownLivePreviewSettingsContent {
        heading_styles: Some(settings::MarkdownHeadingStylesSettingsContent {
            h1: Some(settings::MarkdownHeadingStyleSettingsContent {
                font_size: Some(2.0),
                font_weight: Some(settings::FontWeightContent::BLACK),
            }),
            h2: Some(settings::MarkdownHeadingStyleSettingsContent {
                font_size: Some(0.0),
                font_weight: Some(settings::FontWeightContent::EXTRA_BOLD),
            }),
            ..Default::default()
        }),
        ..Default::default()
    });

    let custom = MarkdownLivePreviewSettings::from_settings(&content);
    assert_eq!(custom.heading_styles.h1.font_size, 2.0);
    assert_eq!(custom.heading_styles.h1.font_weight, FontWeight::BLACK);
    assert_eq!(custom.heading_styles.h2.font_size, 1.4);
    assert_eq!(custom.heading_styles.h2.font_weight, FontWeight::EXTRA_BOLD);
    assert_eq!(
        custom.heading_styles.h3,
        MarkdownHeadingStyles::default().h3
    );
}

#[gpui::test]
async fn test_heading_defaults_match_markdown_preview(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("# One\n## Two\n### Three\n#### Four\n##### Five\n###### Six\nˇbody");
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        let preview = MarkdownStyle::themed(MarkdownFont::Preview, window, cx);
        let levels = preview
            .heading_level_styles
            .as_ref()
            .expect("preview heading styles");
        let rendered = block_markdown_style(window, cx);
        let rendered_levels = rendered
            .heading_level_styles
            .as_ref()
            .expect("block heading styles");
        let sizes = [1.75, 1.4, 1.2, 1.0, 0.875, 0.85];
        for (index, (preview_level, block_level)) in [
            &levels.h1, &levels.h2, &levels.h3, &levels.h4, &levels.h5, &levels.h6,
        ]
        .into_iter()
        .zip([
            &rendered_levels.h1,
            &rendered_levels.h2,
            &rendered_levels.h3,
            &rendered_levels.h4,
            &rendered_levels.h5,
            &rendered_levels.h6,
        ])
        .enumerate()
        {
            let level = index as u8 + 1;
            let preview_level = preview_level.as_ref().expect("preview heading level");
            let configured = MarkdownLivePreviewSettings::get_global(cx)
                .heading_styles
                .for_level(level);
            assert_eq!(configured.font_size, sizes[index]);
            assert_eq!(
                preview_level.font_size,
                Some(gpui::rems(configured.font_size).into())
            );
            assert_eq!(Some(configured.font_weight), preview_level.font_weight);
            let color = preview_level.color.or(preview.heading.text.color);
            let (highlight, _) = editor
                .text_highlights(
                    HighlightKey::MarkdownLivePreview(HEADING_STYLE_BASE + level as usize),
                    cx,
                )
                .expect("native heading highlight");
            assert_eq!(highlight.color, color);
            assert_eq!(highlight.font_weight, preview_level.font_weight);
            assert_eq!(
                block_level
                    .as_ref()
                    .expect("block heading level")
                    .color
                    .or(rendered.heading.text.color)
                    .or(Some(rendered.base_text_style.color)),
                color
            );
        }
    });
}

#[gpui::test]
async fn test_native_heading_line_typography_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("# Heading\nˇbody");
    cx.executor().run_until_parked();

    assert_eq!(applied_block_count(&mut cx), 0);
    assert_eq!(cx.display_text(), "Heading\nbody");
    let (heading_rows, expected_rows) = cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        (
            display.visual_y_for_row(1.0),
            heading_visual_rows(Some(1), cx) as f64,
        )
    });
    assert!(
        (heading_rows - expected_rows).abs() <= 0.0001,
        "native H1 row used {heading_rows} base rows instead of {expected_rows}"
    );

    cx.update_editor(|editor, window, cx| {
        editor.move_up(&Default::default(), window, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), "# Heading\nbody");
}
#[gpui::test]
async fn test_heading_height_uses_font_metrics_and_respects_base_row(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for leading in [1.0, 1.7, 3.0] {
        cx.update(|_, cx| {
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |content| {
                    content.theme.buffer_line_height =
                        Some(settings::BufferLineHeight::Custom(leading));
                });
            });
        });
        cx.executor().run_until_parked();
        cx.update(|_, cx| {
            let theme = theme_settings::ThemeSettings::get_global(cx);
            let metrics = heading_metrics(Some(1), cx);
            let mut font = theme.buffer_font.clone();
            font.weight = metrics.text.font_weight;
            let font_id = cx.text_system().resolve_font(&font);
            let expected_height = (cx.text_system().ascent(font_id, metrics.font_size)
                + cx.text_system().descent(font_id, metrics.font_size).abs())
                * 1.25;
            assert!((metrics.content_line_height - expected_height).abs() < gpui::px(0.001));
            let base = heading_metrics(None, cx).content_line_height;
            let rows = heading_visual_rows(Some(1), cx);
            assert!((rows - (expected_height / base).max(1.0)).abs() < 0.001);
            assert!(rows >= 1.0);
        });
    }
}

#[gpui::test]
async fn test_every_heading_level_has_distinct_content_line_height(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let heights = cx.update(|_window, cx| {
        (1..=6)
            .map(|level| heading_metrics(Some(level), cx).content_line_height)
            .collect::<Vec<_>>()
    });
    for (levels, heights) in (1..=6)
        .collect::<Vec<_>>()
        .windows(2)
        .zip(heights.windows(2))
    {
        assert!(
            heights[0] > heights[1],
            "H{} and H{} collapsed into the same content line height: {:?} and {:?}",
            levels[0],
            levels[1],
            heights[0],
            heights[1]
        );
    }
}
#[gpui::test]
async fn test_native_heading_wraps_with_scaled_font_metrics(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let heading = "scaled native heading words ".repeat(80);
    cx.set_state(&format!("# {heading}\nˇbody"));
    cx.executor().run_until_parked();

    let (wrapped_rows, visual_rows, expected_visual_rows) = cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        let body_row = Point::new(1, 0).to_display_point(&display).row().0;
        (
            body_row,
            display.visual_y_for_row(body_row as f64),
            body_row as f64 * heading_visual_rows(Some(1), cx) as f64,
        )
    });
    assert!(wrapped_rows > 1, "long native heading did not soft-wrap");
    assert!(
        (visual_rows - expected_visual_rows).abs() <= 0.0001,
        "wrapped native heading used {visual_rows} visual rows instead of \
         {expected_visual_rows}"
    );
}

#[gpui::test]
async fn test_all_heading_levels_edit_in_the_main_editor(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let source = "# One\n## Two\n### Three\n#### Four\n##### Five\n###### Six\nbody";
    cx.set_state("# One\n## Two\n### Three\n#### Four\n##### Five\n###### Six\nˇbody");
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), source);
    assert_eq!(cx.display_text(), "One\nTwo\nThree\nFour\nFive\nSix\nbody");
    assert_eq!(applied_block_count(&mut cx), 0);

    cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        for level in 1..=6 {
            let start = display.visual_y_for_row((level - 1) as f64);
            let end = display.visual_y_for_row(level as f64);
            let expected = heading_visual_rows(Some(level), cx) as f64;
            assert!(
                ((end - start) - expected).abs() <= 0.0001,
                "H{level} used {} visual rows instead of {expected}",
                end - start
            );
        }
    });

    let h4_offset = "# One\n## Two\n### Three\n".len();
    cx.update_editor(|editor, window, cx| {
        let cursor = MultiBufferOffset(h4_offset);
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([cursor..cursor]);
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(
        cx.display_text(),
        "One\nTwo\nThree\n#### Four\nFive\nSix\nbody"
    );
    assert_eq!(cx.buffer_text(), source);
}

#[gpui::test]
async fn test_native_heading_composes_with_inline_concealments(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("# **Bold** and *italic*\nˇbody");
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), "Bold and italic\nbody");
    let (actual, expected) = cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        (
            display.visual_y_for_row(1.0),
            heading_visual_rows(Some(1), cx) as f64,
        )
    });
    assert!((actual - expected).abs() <= 0.0001);
}

#[gpui::test]
async fn test_inline_markers_hidden_off_cursor_line(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ˇplain line
        some **bold** and *italic* and `code` here
        a [label](https://example.com) link
    "});
    cx.executor().run_until_parked();

    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            some bold and italic and code here
            a label link
        "}
    );
}

#[gpui::test]
async fn test_per_token_reveal(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ˇplain line
        some **bold** and *italic* text
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            some bold and italic text
        "}
    );

    // Cursor inside the bold span reveals only that span's markers; the
    // italic further along the same line stays rendered.
    cx.set_state(indoc::indoc! {"
        plain line
        some **boˇld** and *italic* text
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            some **bold** and italic text
        "}
    );

    // Cursor in plain text on the same line reveals nothing.
    cx.set_state(indoc::indoc! {"
        plain line
        some **bold** anˇd *italic* text
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            some bold and italic text
        "}
    );

    // A selection sweeping the line reveals everything it touches.
    cx.set_state(indoc::indoc! {"
        plain line
        «some **bold** and *italic* textˇ»
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            some **bold** and *italic* text
        "}
    );

    // A list marker stays rendered while editing elsewhere on its line,
    // and reveals only when the cursor touches it.
    cx.set_state(indoc::indoc! {"
        plain line
        - bullet with **bold** insideˇ
    "});
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("⋯ bullet with bold inside"));
    cx.set_state(indoc::indoc! {"
        plain line
        ˇ- bullet with **bold** inside
    "});
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("- bullet with bold inside"));

    // The boundary just past the marker's trailing space does not reveal it.
    cx.set_state(indoc::indoc! {"
        plain line
        - ˇbullet with **bold** inside
    "});
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("⋯ bullet with bold inside"));

    // A checkbox stays rendered while editing the task text.
    cx.set_state(indoc::indoc! {"
        plain line
        - [ ] task textˇ
    "});
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("⋯ task text"));

    // Moving to another line hides everything again.
    cx.set_state(indoc::indoc! {"
        plainˇ line
        some **bold** and *italic* text
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            some bold and italic text
        "}
    );
}

#[gpui::test]
async fn test_list_markers(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ˇplain line
        - bullet item
        - [ ] open task
        - [x] done task
    "});
    cx.executor().run_until_parked();

    // Bullet and checkbox folds keep the default `⋯` placeholder text; the
    // rendered element replaces it visually.
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            ⋯ bullet item
            ⋯ open task
            ⋯ done task
        "}
    );

    let markers = cx.update_editor(|editor, _, cx| {
        let markers = extract_markers(editor, cx).expect("markdown buffer should produce markers");
        markers
            .inline
            .iter()
            .filter(|marker| matches!(marker.kind, InlineKind::Checkbox { .. }))
            .cloned()
            .collect::<Vec<_>>()
    });
    assert_eq!(markers.len(), 2);

    // Toggling the open task checks it.
    let InlineKind::Checkbox {
        checked,
        marker_range,
    } = markers[0].kind.clone()
    else {
        panic!("expected checkbox marker");
    };
    assert!(!checked);
    let editor = cx.editor.clone();
    cx.update(|_, cx| {
        toggle_task_marker(&editor.downgrade(), &marker_range, checked, cx);
    });
    cx.executor().run_until_parked();
    assert!(cx.buffer_text().contains("- [x] open task"));

    // Toggling the done task unchecks it.
    let InlineKind::Checkbox {
        checked,
        marker_range,
    } = markers[1].kind.clone()
    else {
        panic!("expected checkbox marker");
    };
    assert!(checked);
    let editor = cx.editor.clone();
    cx.update(|_, cx| {
        toggle_task_marker(&editor.downgrade(), &marker_range, checked, cx);
    });
    cx.executor().run_until_parked();
    assert!(cx.buffer_text().contains("- [ ] done task"));
}

#[gpui::test]
async fn test_block_widgets(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ˇplain first line
        extra spacing line

        # Heading

        | a | b |
        | - | - |
        | 1 | 2 |

        ---

        ```python
        import pandas as pd
        ```

        > a quote

        last line
    "});
    cx.executor().run_until_parked();

    // Table, horizontal rule, code block, and blockquote. Headings use native line styles.
    assert_eq!(applied_block_count(&mut cx), 4);

    // An adjacent row leaves the heading in its rendered state.
    cx.set_state(indoc::indoc! {"
        plain first line
        extra spacing line
        ˇ
        # Heading

        | a | b |
        | - | - |
        | 1 | 2 |

        ---

        ```python
        import pandas as pd
        ```

        > a quote

        last line
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 4);

    cx.set_state(indoc::indoc! {"
        plain first line
        extra spacing line

        # Headingˇ

        | a | b |
        | - | - |
        | 1 | 2 |

        ---

        ```python
        import pandas as pd
        ```

        > a quote

        last line
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 4);
}

#[gpui::test]
async fn test_frontmatter_renders_as_block(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ---
        title: Some Note
        parent: lectures
        ---

        body ˇtext
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // Cursor inside the frontmatter does NOT reveal the raw YAML: the
    // Properties card is edited through its widget (like tables and images),
    // so the cursor landing at the top of a freshly opened file keeps the
    // card rendered.
    cx.set_state(indoc::indoc! {"
        ---
        title: Some Noteˇ
        parent: lectures
        ---

        body text
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // Marking the block explicitly revealed (what the card's `</>` button
    // does) removes the widget while the cursor stays inside.
    cx.update_editor(|editor, _, cx| {
        let range = extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Frontmatter => Some(block.range.clone()),
                _ => None,
            })
            .expect("frontmatter");
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.source_revealed = Some(range);
        }
        apply_decorations(editor, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);
}

#[test]
fn test_frontmatter_timestamps_display_compactly() {
    assert_eq!(
        display_scalar_property("2026-09-26T00:00:00.000Z"),
        "2026-09-26"
    );
    assert_eq!(display_scalar_property("2026-09-26T00:00:00"), "2026-09-26");
    assert_eq!(
        display_scalar_property("2026-09-26T14:30:15"),
        "2026-09-26 14:30"
    );
    let with_offset = chrono::DateTime::parse_from_rfc3339("2026-09-26T14:30:00Z")
        .map(|timestamp| {
            timestamp
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .ok();
    assert_eq!(
        Some(display_scalar_property("2026-09-26T14:30:00Z")),
        with_offset
    );
    assert_eq!(display_scalar_property("2026-09-26"), "2026-09-26");
    assert_eq!(display_scalar_property("Some Note"), "Some Note");
    assert_eq!(display_scalar_property("4.5"), "4.5");
}

#[test]
fn test_parse_frontmatter_properties() {
    let source = indoc::indoc! {r#"
        ---
        title: "Some Note"
        date: 2026-05-31T00:00:00.000Z
        rating: 4.5
        published: false
        empty:
        tags:
          - alpha
          - "beta"
        aliases: [one, two]
        ---"#};

    let properties = parse_frontmatter_properties(source);
    let by_key: Vec<(&str, &FrontmatterValue)> = properties
        .iter()
        .map(|property| (property.key.as_str(), &property.value))
        .collect();
    assert_eq!(properties.len(), 7);

    let scalar = |value: &FrontmatterValue| match value {
        FrontmatterValue::Scalar(text) => text.clone(),
        _ => panic!("expected scalar"),
    };
    let list = |value: &FrontmatterValue| match value {
        FrontmatterValue::List(items) => items.clone(),
        _ => panic!("expected list"),
    };

    assert_eq!(by_key[0].0, "title");
    assert_eq!(scalar(by_key[0].1), "Some Note");
    assert_eq!(scalar(by_key[1].1), "2026-05-31T00:00:00.000Z");
    assert_eq!(scalar(by_key[2].1), "4.5");
    assert_eq!(scalar(by_key[3].1), "false");
    assert_eq!(scalar(by_key[4].1), "");
    assert_eq!(list(by_key[5].1), vec!["alpha", "beta"]);
    assert_eq!(list(by_key[6].1), vec!["one", "two"]);

    // The value span starts right after the separator and covers the raw
    // (quoted) text, so an in-place rewrite replaces exactly the value.
    let title = &properties[0];
    assert_eq!(&source[title.value_span.clone()], " \"Some Note\"");
}

#[test]
fn test_parse_frontmatter_nested_mapping() {
    // Issue #207: a nested mapping used to show as "Empty".
    let source = indoc::indoc! {r#"
        ---
        period:
          start: "2026-03"
          end: "2026-09"
        venue:
          # where it was held
          name: ICIS
          location:
            city: Bangkok
        title: After
        ---"#};

    let properties = parse_frontmatter_properties(source);
    assert_eq!(properties.len(), 3);
    assert!(matches!(
        &properties[0].value,
        FrontmatterValue::Mapping(entries) if entries == &["start: 2026-03", "end: 2026-09"]
    ));
    // Only direct children are summarized; a child that nests further
    // shows as `key: …`.
    assert!(matches!(
        &properties[1].value,
        FrontmatterValue::Mapping(entries) if entries == &["name: ICIS", "location: …"]
    ));
    assert!(matches!(&properties[2].value, FrontmatterValue::Scalar(text) if text == "After"));
}

#[test]
fn test_parse_frontmatter_properties_toml() {
    let source = indoc::indoc! {r#"
        +++
        title = "TOML Note"
        draft = true
        +++"#};

    let properties = parse_frontmatter_properties(source);
    assert_eq!(properties.len(), 2);
    assert_eq!(properties[0].key, "title");
    assert!(matches!(&properties[0].value, FrontmatterValue::Scalar(text) if text == "TOML Note"));
    assert!(matches!(&properties[1].value, FrontmatterValue::Scalar(text) if text == "true"));
}

#[gpui::test]
async fn test_frontmatter_property_edit_round_trip(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ---
        title: Old Title
        ---

        body ˇtext
    "});
    cx.executor().run_until_parked();

    let frontmatter_range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Frontmatter => Some(block.range.clone()),
                _ => None,
            })
            .expect("frontmatter")
    });
    let editor = cx.editor.clone();

    // Clicking a value mounts an editor seeded with the raw value.
    let weak = editor.downgrade();
    let edit_range = frontmatter_range.clone();
    cx.update(|window, cx| start_property_edit(weak, edit_range, "title".into(), None, window, cx));
    let property_editor = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.active_property.as_ref())
            .map(|active| active.editor.clone())
            .expect("active property editor")
    });
    cx.update(|window, cx| {
        property_editor.update(cx, |editor, cx| {
            assert_eq!(editor.text(cx), "Old Title");
            editor.set_text("New Title", window, cx);
        });
    });

    // Committing writes the new value back into the frontmatter line.
    cx.update_editor(|editor, _, cx| {
        assert_eq!(commit_active_property(editor, cx), None);
    });
    cx.executor().run_until_parked();
    let text = cx.update_editor(|editor, _, cx| editor.text(cx));
    assert!(text.contains("title: New Title"), "{text:?}");

    // "Add property" commits a `<key>: ` line before the closing delimiter
    // and hands back the key so Enter can chain into editing its value.
    let weak = editor.downgrade();
    let add_range = frontmatter_range;
    cx.update(|window, cx| start_add_property(weak, add_range, window, cx));
    let key_editor = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.active_property.as_ref())
            .map(|active| active.editor.clone())
            .expect("active key editor")
    });
    cx.update(|window, cx| {
        key_editor.update(cx, |editor, cx| editor.set_text("tags", window, cx));
    });
    let created = cx.update_editor(|editor, _, cx| commit_active_property(editor, cx));
    assert_eq!(created.as_deref(), Some("tags"));
    cx.executor().run_until_parked();
    let text = cx.update_editor(|editor, _, cx| editor.text(cx));
    assert!(text.contains("title: New Title\ntags: \n---"), "{text:?}");
}

fn property_bounds(cx: &mut EditorTestContext, index: usize) -> gpui::Bounds<Pixels> {
    cx.cx
        .debug_bounds(format!("mdlp-property-{index}").leak())
        .expect("the property is rendered")
}

fn active_property_editor(cx: &mut EditorTestContext) -> Option<Entity<Editor>> {
    cx.update_editor(|editor, _, _| {
        let addon = editor.addon::<LivePreviewAddon>()?;
        Some(addon.active_property.as_ref()?.editor.clone())
    })
}

#[gpui::test]
async fn test_long_frontmatter_values_wrap_inside_the_pane(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let long = "some words ".repeat(30);
    let unbroken = "abcdefgh/".repeat(40);
    cx.set_state(&format!(
        "---\nshort: hi\nlong: {long}\nlink: {unbroken}\nlist: [{long}, b]\n---\n\nbodyˇ\n"
    ));
    for width in [500., 900.] {
        cx.cx
            .simulate_resize(gpui::size(gpui::px(width), gpui::px(900.)));
        cx.executor().run_until_parked();
        let pane = cx.update_editor(|editor, _, _| *editor.last_bounds().expect("editor drawn"));
        let short = property_bounds(&mut cx, 0);
        for index in 0..4 {
            let row = property_bounds(&mut cx, index);
            assert!(row.right() < pane.right(), "row {index} at {width}");
            assert_eq!(row.size.width, short.size.width);
            if index > 0 {
                assert!(row.size.height > short.size.height * 1.5, "row {index}");
            }
        }

        // Editing keeps the text inside the pane, at the height it had.
        let row = property_bounds(&mut cx, 1);
        cx.cx.simulate_click(
            row.origin + gpui::point(gpui::px(16.), gpui::px(10.)),
            Modifiers::none(),
        );
        cx.executor().run_until_parked();
        assert!(active_property_editor(&mut cx).is_some());
        let editing = property_bounds(&mut cx, 1);
        assert_eq!(editing.size.width, row.size.width);
        assert!(
            (editing.size.height - row.size.height).abs() <= gpui::px(1.),
            "{:?} became {:?} at {width}",
            row.size.height,
            editing.size.height
        );
        cx.update_editor(|editor, _, cx| commit_active_property(editor, cx));
        cx.executor().run_until_parked();
    }
}

#[gpui::test]
async fn test_clicking_a_frontmatter_value_puts_the_cursor_there(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(
        "---\nplain: alpha beta gamma\nquoted: \"alpha beta gamma\"\n\
         date: 2026-03-01T00:00:00.000Z\n---\n\nbodyˇ\n",
    );
    cx.executor().run_until_parked();
    let mut click = |index: usize, x: f32| {
        let row = property_bounds(&mut cx, index);
        let position = gpui::point(row.left() + gpui::px(x), row.center().y);
        cx.cx.simulate_click(position, Modifiers::none());
        cx.executor().run_until_parked();
        let editor = active_property_editor(&mut cx).expect("the value is being edited");
        cx.update(|_, cx| {
            let editor = editor.read(cx);
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let head = editor.selections.newest_anchor().head();
            (head.to_offset(&snapshot).0, snapshot.len().0)
        })
    };
    // The text starts 12px into the row.
    let (near, _) = click(0, 13.);
    assert_eq!(near, 0);
    let (middle, length) = click(0, 60.);
    assert!(0 < middle && middle < length, "{middle}");
    // The opening quote is not shown, so the same place is one byte further.
    let (quoted, _) = click(1, 60.);
    assert_eq!(quoted, middle + 1);
    // A date is shown shortened, so its editor starts at the end.
    let (date, length) = click(2, 30.);
    assert_eq!(date, length);
}

#[gpui::test]
async fn test_enter_commits_a_wrapping_widget_editor(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update(|_, cx| {
        let bindings = settings::KeymapFile::load_asset_allow_partial_failure(
            settings::DEFAULT_KEYMAP_PATH,
            cx,
        )
        .expect("the default keymap parses");
        cx.bind_keys(bindings);
    });
    cx.set_state("---\ntitle: old\n---\n\n| a | b |\n| --- | --- |\n| cell | 2 |\n\nbodyˇ\n");
    cx.executor().run_until_parked();

    let row = property_bounds(&mut cx, 0);
    cx.cx.simulate_click(row.center(), Modifiers::none());
    cx.cx.simulate_input("er");
    cx.simulate_keystroke("enter");
    cx.executor().run_until_parked();
    assert!(active_property_editor(&mut cx).is_none());

    let cell = cell_bounds(&mut cx, "mdlp-cell-0-0");
    cx.cx.simulate_click(
        gpui::point(cell.right() - gpui::px(4.), cell.center().y),
        Modifiers::none(),
    );
    cx.cx.simulate_input("s");
    cx.simulate_keystroke("enter");
    cx.executor().run_until_parked();
    let text = cx.buffer_text();
    assert!(text.contains("title: older\n---"), "{text:?}");
    assert!(text.contains("| cells | 2 |"), "{text:?}");
}

fn applied_block_count(cx: &mut EditorTestContext) -> usize {
    cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .unwrap()
            .applied_blocks
            .len()
    })
}

#[gpui::test]
async fn test_buffer_search_highlights_native_heading_without_stealing_focus(
    cx: &mut TestAppContext,
) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("## Searchable heading\nSearchable bodyˇ");
    cx.executor().run_until_parked();

    let matches = cx.update_editor(|editor, _window, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let second_match_start = "## Searchable heading\n".len();
        let ranges = vec![
            snapshot.anchor_before(MultiBufferOffset(3))
                ..snapshot.anchor_after(MultiBufferOffset(13)),
            snapshot.anchor_before(MultiBufferOffset(second_match_start))
                ..snapshot.anchor_after(MultiBufferOffset(second_match_start + 10)),
        ];
        editor.highlight_background(
            HighlightKey::BufferSearchHighlights,
            &ranges,
            |_, theme| theme.colors().search_match_background,
            cx,
        );
        editor.set_collapse_matches(true);
        ranges
    });

    for match_index in [0, 1, 0] {
        cx.update_editor(|editor, window, cx| {
            editor.activate_match(match_index, &matches, SearchToken::default(), window, cx);
        });
        cx.executor().run_until_parked();
        assert_eq!(cx.display_text(), "Searchable heading\nSearchable body");
    }

    let (head, visual_height, expected_visual_height) = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let display = editor.display_snapshot(cx);
        (
            editor
                .selections
                .newest_anchor()
                .head()
                .to_offset(&snapshot)
                .0,
            display.visual_y_for_row(1.0),
            heading_visual_rows(Some(2), cx) as f64,
        )
    });
    assert_eq!(
        head, 3,
        "reverse search did not return to the heading match"
    );
    assert!(
        (visual_height - expected_visual_height).abs() <= 0.0001,
        "search navigation changed the native H2 row height"
    );
}

#[gpui::test]
async fn test_heading_styles_after_typing_line_terminator(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("# helloˇ");
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), "# hello");

    cx.update_editor(|editor, window, cx| {
        editor.newline(&Default::default(), window, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), "hello\n");
    let (actual, expected) = cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        (
            display.visual_y_for_row(1.0),
            heading_visual_rows(Some(1), cx) as f64,
        )
    });
    assert!((actual - expected).abs() <= 0.0001);
}

#[gpui::test]
async fn test_disabling_restores_raw_markdown(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    let source = indoc::indoc! {"
        ˇplain line
        some **bold** text

        # Heading
    "};
    cx.set_state(source);
    cx.executor().run_until_parked();
    assert_ne!(cx.display_text(), cx.buffer_text());

    cx.update_editor(|editor, _window, cx| {
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.enabled_override = Some(false);
        }
        recompute(editor, cx);
    });
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(cx.display_text(), cx.buffer_text());

    cx.update_editor(|editor, _window, cx| {
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.enabled_override = Some(true);
        }
        recompute(editor, cx);
    });
    cx.executor().run_until_parked();
    assert_ne!(cx.display_text(), cx.buffer_text());
}

#[gpui::test]
async fn test_settings_changes_toggle_live_preview_without_reopening(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇplain line\nsome **bold** text\n");
    cx.executor().run_until_parked();
    assert_ne!(cx.display_text(), cx.buffer_text());

    cx.cx.update(|window, cx| {
        let style = block_markdown_style(window, cx);
        let buffer_font_family = theme_settings::ThemeSettings::get_global(cx)
            .buffer_font
            .family
            .clone();
        assert_eq!(style.base_text_style.font_family, buffer_font_family);
    });

    cx.cx.update(|_window, cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content
                    .markdown_live_preview
                    .get_or_insert_default()
                    .enabled = Some(false);
            });
        });
    });
    cx.executor().run_until_parked();

    pretty_assertions::assert_eq!(cx.display_text(), cx.buffer_text());
}

#[gpui::test]
async fn test_font_family_applies_only_while_rendering(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇ# Title\nsome **bold** text\n");
    cx.executor().run_until_parked();

    let buffer_font_family = cx.cx.update(|_window, cx| {
        theme_settings::ThemeSettings::get_global(cx)
            .buffer_font
            .family
            .clone()
    });
    let editor_font_family = |cx: &mut EditorTestContext| {
        cx.update_editor(|editor, _window, cx| editor.style(cx).text.font_family.clone())
    };
    assert_eq!(editor_font_family(&mut cx), buffer_font_family);

    cx.cx.update(|_window, cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content.markdown_preview.get_or_insert_default().font_family =
                    Some(settings::FontFamilyName("Avenir Next".into()));
            });
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(
        editor_font_family(&mut cx),
        SharedString::from("Avenir Next")
    );
    cx.cx.update(|window, cx| {
        let style = block_markdown_style(window, cx);
        assert_eq!(
            style.base_text_style.font_family,
            SharedString::from("Avenir Next")
        );
    });

    // Showing source puts the note back in the buffer font.
    cx.update_editor(|editor, _window, cx| {
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.enabled_override = Some(false);
        }
        recompute(editor, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(editor_font_family(&mut cx), buffer_font_family);

    cx.update_editor(|editor, _window, cx| {
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.enabled_override = Some(true);
        }
        recompute(editor, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(
        editor_font_family(&mut cx),
        SharedString::from("Avenir Next")
    );
}

#[gpui::test]
async fn test_extended_markdown_coverage(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ˇplain line
        visit <https://example.com> or [text][ref] or [collapsed][]

        Setext Title
        ============

        <div>html block</div>
    "});
    cx.executor().run_until_parked();

    // Autolink angle brackets and reference-link syntax are concealed.
    assert!(
        cx.display_text()
            .contains("visit https://example.com or text or collapsed")
    );
    // Setext heading and HTML block render as widgets.
    assert_eq!(applied_block_count(&mut cx), 2);

    // Plain bracketed prose is NOT treated as a link: tree-sitter cannot
    // resolve reference definitions, so `[TODO]` must keep its brackets.
    cx.set_state("ˇplain line\nthis is [TODO] for later\n");
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("this is [TODO] for later"));

    // Mid-sentence images conceal their syntax, leaving the alt text.
    cx.set_state("ˇplain line\nbroken: ![missing image](nonexistent.png) here\n");
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("broken: missing image here"));
}

#[gpui::test]
async fn test_restored_generic_folds_are_removed(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇplain\nsome **bold** text\n");
    cx.executor().run_until_parked();

    // Simulate a fold restored from a session saved before concealment folds
    // were excluded from persistence: a default `⋯` placeholder sitting
    // exactly on the `**` marker before "bold".
    cx.update_editor(|editor, window, cx| {
        editor.fold_ranges(
            vec![MultiBufferOffset(11)..MultiBufferOffset(13)],
            false,
            window,
            cx,
        );
    });
    assert!(cx.display_text().contains('⋯'));

    // The next reparse heals it: the stale fold is removed and the marker is
    // concealed again.
    cx.set_state("editedˇ\nsome **bold** text\n");
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(cx.display_text(), "edited\nsome bold text\n");
}

#[gpui::test]
async fn test_non_markdown_buffers_untouched(cx: &mut TestAppContext) {
    init_test(cx);
    let mut cx = EditorTestContext::new(cx).await;

    cx.set_state("ˇsome **text** that is not markdown\n");
    cx.executor().run_until_parked();

    pretty_assertions::assert_eq!(cx.display_text(), cx.buffer_text());
    let has_decorations = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .is_some_and(|addon| !addon.applied_blocks.is_empty())
    });
    assert!(!has_decorations);
}

#[gpui::test]
async fn test_linked_image_renders_as_block(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(
        "ˇplain line\n\n[![Clickable image](https://example.com/a.png)](https://example.com)\n",
    );
    cx.executor().run_until_parked();
    let block_count = applied_block_count(&mut cx);
    if block_count != 1 {
        let debug: Vec<String> = cx.update_editor(|editor, _, cx| {
            let buffer = editor.buffer().read(cx).as_singleton().unwrap();
            let snapshot = buffer.read(cx).snapshot();
            snapshot
                .syntax_layers()
                .flat_map(|layer| {
                    let mut nodes = Vec::new();
                    let mut stack = vec![layer.node()];
                    while let Some(node) = stack.pop() {
                        nodes.push(format!("{} {:?}", node.kind(), node.byte_range()));
                        for index in (0..node.child_count()).rev() {
                            if let Some(child) = node.child(index) {
                                stack.push(child);
                            }
                        }
                    }
                    nodes
                })
                .collect()
        });
        panic!(
            "expected 1 linked-image block, got {block_count}; tree was:\n{}",
            debug.join("\n")
        );
    }
}

#[gpui::test]
async fn test_images_section_context(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {r#"
        ˇ## 9. Images

        Inline image:

        ![Placeholder image](https://placehold.co/300x150.png "A placeholder")

        Reference-style image:

        ![Placeholder ref][img]

        Image as a link:

        [![Clickable image](https://placehold.co/150x60.png)](https://example.com)

        Broken image (alt text should show): ![missing image](nonexistent.png)

        [img]: https://placehold.co/200x100.png
    "#});
    cx.executor().run_until_parked();
    let (blocks, rows): (usize, Vec<(u32, u32)>) = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        let rows = addon
            .applied_blocks
            .iter()
            .map(|block| {
                (
                    block.range.start.to_point(&snapshot).row,
                    block.range.end.to_point(&snapshot).row,
                )
            })
            .collect();
        (addon.applied_blocks.len(), rows)
    });
    // Inline image, reference image, and linked image. The heading is native text.
    assert_eq!(blocks, 3, "applied block rows: {rows:?}");
    assert!(
        rows.contains(&(12, 12)),
        "linked image row missing: {rows:?}"
    );
}

fn decoration_passes(cx: &mut EditorTestContext) -> usize {
    cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .expect("live preview is attached")
            .decoration_passes
    })
}

/// What `apply_decorations` leaves on screen: the display text and the widgets.
fn decorations(
    editor: &mut Editor,
    cx: &mut Context<Editor>,
) -> (String, Vec<(usize, usize, bool)>) {
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let text = editor.display_text(cx);
    let mut blocks = editor
        .addon::<LivePreviewAddon>()
        .expect("live preview is attached")
        .applied_blocks
        .iter()
        .map(|block| {
            (
                block.range.start.to_offset(&snapshot).0,
                block.range.end.to_offset(&snapshot).0,
                block.below,
            )
        })
        .collect::<Vec<_>>();
    blocks.sort();
    (text, blocks)
}

fn select_offsets(cx: &mut EditorTestContext, range: Range<usize>) {
    cx.update_editor(|editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(range.start)..MultiBufferOffset(range.end)])
        });
    });
    cx.executor().run_until_parked();
}

// A mouse can send a thousand moves a second, and each used to redo every
// decoration in the file (#263).
#[gpui::test]
async fn test_selecting_redoes_decorations_only_when_the_reveal_changes(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let text = "- first item\n- second item\n\nplain words here\n";
    cx.set_state(&format!("ˇ{text}"));
    cx.executor().run_until_parked();

    let plain = text.find("plain").expect("in the text");
    select_offsets(&mut cx, plain..plain);
    let before = decoration_passes(&mut cx);
    for length in 1..10 {
        select_offsets(&mut cx, plain..plain + length);
    }
    assert_eq!(decoration_passes(&mut cx), before);

    // Extending over the second bullet reveals it, and only that step counts.
    let second = text.find("- second").expect("in the text");
    for start in (second..plain).rev() {
        select_offsets(&mut cx, start..plain);
    }
    assert!(decoration_passes(&mut cx) > before);
    assert!(decoration_passes(&mut cx) <= before + 2);
    let shown = cx.update_editor(|editor, _, cx| editor.display_text(cx));
    assert!(shown.contains("- second item"), "{shown:?}");
}

#[gpui::test]
async fn test_skipping_decorations_shows_the_same_as_redoing_them(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let text = "# Title\n\nSome **bold** and [link](https://a.b) words.\n\n- [ ] task\n- item\n\n\
                > quoted `code`\n\n```rust\nlet x = 1;\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n\
                ## Next\n\n$$\nx^2\n$$\n\nlast *words*\n";
    cx.set_state(&format!("ˇ{text}"));
    cx.executor().run_until_parked();

    let mut skipped = 0;
    for offset in 0..text.len() {
        for range in [
            offset..offset,
            offset..(offset + 25).min(text.len()),
            10..offset.max(10),
        ] {
            let before = decoration_passes(&mut cx);
            select_offsets(&mut cx, range.clone());
            skipped += usize::from(decoration_passes(&mut cx) == before);
            cx.update_editor(|editor, _, cx| {
                let shown = decorations(editor, cx);
                apply_decorations(editor, cx);
                assert_eq!(shown, decorations(editor, cx), "selecting {range:?}");
            });
        }
    }
    assert!(
        skipped > 0,
        "the comparison needs selections that were skipped"
    );
}

#[gpui::test]
async fn test_embed_loaded_for_another_editor_appears_on_selection(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let key = cx.update_editor(|editor, _, cx| EmbedKey {
        source_directory: buffer_base_directory(editor, cx),
        target: "Other".into(),
        section: None,
    });
    let set_entry = |cx: &mut EditorTestContext, entry| {
        cx.update(|_, cx| {
            cx.default_global::<EmbedCache>()
                .entries
                .insert(key.clone(), entry)
        });
    };
    set_entry(&mut cx, EmbedEntry::Pending);
    cx.set_state("ˇplain words\n\n![[Other]]\n");
    cx.executor().run_until_parked();
    set_entry(
        &mut cx,
        EmbedEntry::Ready {
            body: "loaded body".into(),
            path: ProjectPath {
                worktree_id: project::WorktreeId::from_usize(0),
                path: util::rel_path::rel_path("Other.md").into(),
            },
            absolute: "/Other.md".into(),
        },
    );

    select_offsets(&mut cx, 1..1);
    let sources = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .expect("live preview is attached")
            .applied_blocks
            .iter()
            .map(|block| block.source.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        sources.iter().any(|source| source.contains("loaded body")),
        "{sources:?}"
    );
}

#[gpui::test]
async fn test_concealments_invisible_to_fold_machinery(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇplain line\nsome **bold** text\n");
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("some bold text"));

    // "Unfold All" must not reveal concealments: they are not folds.
    cx.update_editor(|editor, window, cx| {
        editor.unfold_all(&Default::default(), window, cx);
    });
    cx.executor().run_until_parked();
    assert!(
        cx.display_text().contains("some bold text"),
        "unfold-all revealed concealments: {}",
        cx.display_text()
    );

    // Fold queries (what the gutter and fold persistence read) see nothing.
    let fold_count = cx.update_editor(|editor, window, cx| {
        let _ = &window;
        let snapshot = editor.snapshot(window, cx);
        let len = snapshot.buffer_snapshot().len();
        snapshot.folds_in_range(MultiBufferOffset(0)..len).count()
    });
    assert_eq!(fold_count, 0);

    // No row reads as folded (the gutter's chevron predicate), across
    // concealed inline markers, bullets, headings, and rules.
    cx.set_state(indoc::indoc! {"
        ˇplain line

        # Heading

        ---

        - bullet with **bold** text
        - [ ] a task

        [a link](https://example.com)
    "});
    cx.executor().run_until_parked();
    // The gutter's chevron predicate: fold-map folds only.
    let folded_rows: Vec<u32> = cx.update_editor(|editor, window, cx| {
        let _ = &window;
        let snapshot = editor.snapshot(window, cx);
        let max_row = snapshot.buffer_snapshot().max_point().row;
        (0..=max_row)
            .filter(|row| {
                snapshot
                    .fold_snapshot()
                    .is_line_folded(multi_buffer::MultiBufferRow(*row))
            })
            .collect()
    });
    assert_eq!(folded_rows, Vec::<u32>::new());
}

#[gpui::test]
fn test_image_source_resolution_decodes_percent_encoding(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join("mdlp-resolver-test");
    std::fs::create_dir_all(&dir).unwrap();
    // macOS screenshot names mix ASCII spaces (percent-encoded in links)
    // with a raw narrow no-break space before "AM".
    let file_name = "Screenshot 2026-08-09 at 11.38.37\u{202f}AM.png";
    std::fs::write(dir.join(file_name), b"png").unwrap();

    let image_cache = cx.update(RetainAllImageCache::new);
    let destination = "Screenshot%202026-08-09%20at%2011.38.37\u{202f}AM.png";
    assert!(
        resolve_image_source(destination, Some(&dir), &image_cache).is_some(),
        "percent-encoded path failed to resolve"
    );
    assert!(resolve_image_source("missing%20file.png", Some(&dir), &image_cache).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[gpui::test]
async fn test_image_size_syntax(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        ![sized|640](a.png)

        ![sized dims|320x200](b.png)

        ![unsized](c.png)
    "});
    cx.executor().run_until_parked();
    let widths: Vec<Option<f32>> = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .filter_map(|block| match block.kind {
                BlockRenderKind::Image { display_width, .. } => Some(display_width),
                _ => None,
            })
            .collect()
    });
    assert_eq!(widths, vec![Some(640.), Some(320.), None]);
}

/// Drives the drop half of an image drag: moves the image on `row` so it lands
/// above `target_row`, which is what `finish_image_move` does on mouse up.
fn drop_image_on_row(cx: &mut EditorTestContext, row: u32, target_row: u32) {
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let range = snapshot.anchor_before(Point::new(row, 0))
            ..snapshot.anchor_after(Point::new(row, snapshot.line_len(MultiBufferRow(row))));
        move_image_to_row(editor, &range, target_row, cx);
    });
    cx.executor().run_until_parked();
}

/// Right-clicking an image widget must open the widget's own menu, whose
/// reveal entry targets the image file, rather than the editor's default
/// menu, whose reveal entry targets the note. The two are told apart by the
/// cursor: the default menu moves it to the clicked line first. The menu
/// itself cannot be observed here — it takes focus through next-frame
/// callbacks, which the test platform only runs from inside gpui.
#[gpui::test]
async fn test_right_clicking_an_image_opens_the_image_menu(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇtop\n\n![shot](a.png)\n\nbottom");
    cx.executor().run_until_parked();

    let image = cx
        .cx
        .debug_bounds("MDLP-IMAGE-a.png")
        .expect("the image widget should have been laid out");
    cx.cx.simulate_event(MouseDownEvent {
        position: image.center(),
        button: MouseButton::Right,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.executor().run_until_parked();

    cx.assert_editor_state("ˇtop\n\n![shot](a.png)\n\nbottom");
    let selected_row = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.selected_image.clone())
            .map(|range| range.start.to_point(&snapshot).row)
    });
    assert_eq!(
        selected_row,
        Some(2),
        "the right-clicked image should be selected"
    );
}

#[test]
fn test_local_image_path_resolves_only_files_on_disk() {
    let dir = tempfile::tempdir().expect("failed to create a temp dir");
    let notes = dir.path().join("notes");
    let images = dir.path().join("images");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::create_dir_all(&images).unwrap();
    std::fs::write(images.join("my shot.png"), b"png").unwrap();

    assert_eq!(
        local_image_path("../images/my%20shot.png", Some(&notes)),
        Some(std::fs::canonicalize(images.join("my shot.png")).unwrap())
    );
    assert_eq!(
        local_image_path("../images/missing.png", Some(&notes)),
        None
    );
    assert_eq!(
        local_image_path("https://example.com/shot.png", Some(&notes)),
        None
    );
    assert_eq!(
        local_image_path("data:image/png;base64,AAAA", Some(&notes)),
        None
    );
    assert_eq!(local_image_path("shot.png", None), None);
}

#[gpui::test]
fn test_embedded_note_images_resolve_beside_the_embedded_note(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("failed to create a temp dir");
    let embedding = dir.path().join("vault");
    let embedded = embedding.join("sub");
    std::fs::create_dir_all(&embedded).unwrap();
    // The same relative path exists beside both notes; the embedded note
    // means its own.
    std::fs::write(embedding.join("chart.png"), b"wrong").unwrap();
    std::fs::write(embedded.join("chart.png"), b"right").unwrap();

    let path = cx.update(|_| ProjectPath {
        worktree_id: project::WorktreeId::from_usize(0),
        path: util::rel_path::rel_path("sub/Embedded.md").into(),
    });
    let ready = EmbedState::Ready {
        body: "![](chart.png)".into(),
        path,
        absolute: embedded.join("Embedded.md"),
    };
    let base = ready.image_base_directory(Some(&embedding));
    assert_eq!(base.as_deref(), Some(embedded.as_path()));
    assert_eq!(
        local_image_path("chart.png", base.as_deref()),
        Some(std::fs::canonicalize(embedded.join("chart.png")).unwrap())
    );

    // Until the note loads there is nothing to resolve; the embedding
    // note's folder stands in.
    assert_eq!(
        EmbedState::Loading
            .image_base_directory(Some(&embedding))
            .as_deref(),
        Some(embedding.as_path())
    );
}

/// The whole gesture, end to end, through real event dispatch: press on one
/// of two image widgets, drag past the arming threshold, cross the document,
/// release. This is what catches wiring bugs the unit tests cannot — most
/// importantly that the image that moves is the one that was pressed, which
/// broke in the field when every image block shared one element id and any
/// block's listener could claim the gesture.
#[gpui::test]
async fn test_the_full_drag_gesture_moves_the_pressed_image(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇtop\n\n![first](a.png)\n\n![second](b.png)\n\nbottom");
    cx.executor().run_until_parked();

    let first = cx
        .cx
        .debug_bounds("MDLP-IMAGE-a.png")
        .expect("the first image widget should have been laid out");

    // Press the first image and move past gpui's drag-arming threshold.
    cx.cx.simulate_event(MouseDownEvent {
        position: first.center(),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.cx.simulate_event(gpui::MouseMoveEvent {
        position: first.center() + gpui::point(gpui::px(8.), gpui::px(8.)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    cx.executor().run_until_parked();

    // Drag to the upper half of the last line, targeting the boundary above
    // it, and release there.
    let last_display_row =
        cx.update_editor(|editor, _, cx| editor.display_snapshot(cx).max_point().row());
    let last_line = cx.pixel_position_for(editor::DisplayPoint::new(last_display_row, 0));
    let drop_position = gpui::point(last_line.x, last_line.y - gpui::px(2.));
    cx.cx.simulate_event(gpui::MouseMoveEvent {
        position: drop_position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    cx.executor().run_until_parked();
    cx.cx.simulate_event(gpui::MouseUpEvent {
        position: drop_position,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    cx.executor().run_until_parked();

    pretty_assertions::assert_eq!(
        cx.buffer_text(),
        "top\n\n![second](b.png)\n\n![first](a.png)\n\nbottom",
        "the image that moves must be the one that was pressed"
    );
}

/// Sweeping a drag across heading widgets and other image widgets must keep
/// the drop cursor tracking the pointer the whole way; in the field the caret
/// froze partway through such a sweep while the pointer kept moving.
#[gpui::test]
async fn test_drop_tracking_survives_a_sweep_across_widgets(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(
        "ˇ# Title\n\nintro paragraph\n\n## Section\n\nfirst\n\n![a](a.png)\n\n![b](b.png)\n\nbottom",
    );
    cx.executor().run_until_parked();

    let second = cx
        .cx
        .debug_bounds("MDLP-IMAGE-b.png")
        .expect("the second image widget should have been laid out");
    let first = cx
        .cx
        .debug_bounds("MDLP-IMAGE-a.png")
        .expect("the first image widget should have been laid out");

    cx.cx.simulate_event(MouseDownEvent {
        position: second.center(),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.cx.simulate_event(gpui::MouseMoveEvent {
        position: second.center() + gpui::point(gpui::px(8.), gpui::px(8.)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    cx.executor().run_until_parked();

    // Sweep upward through the first image widget and the headings to the
    // very top of the document, in small steps like a real pointer.
    let x = first.center().x;
    let mut y = second.center().y;
    let top = gpui::px(4.);
    while y > top {
        y -= gpui::px(20.);
        cx.cx.simulate_event(gpui::MouseMoveEvent {
            position: gpui::point(x, y.max(top)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
        cx.executor().run_until_parked();
    }

    let cursor_row = cx.update_editor(|editor, _, cx| {
        editor
            .selections
            .newest::<Point>(&editor.display_snapshot(cx))
            .head()
            .row
    });
    assert_eq!(
        cursor_row, 0,
        "after sweeping to the top of the document the drop cursor should \
         have followed the pointer to row 0, not frozen partway"
    );
}

/// The pointer-to-boundary mapping that decides where a dragged image lands,
/// driven against a really painted editor. It is the one piece of the drag
/// built on hand-rolled geometry, and nothing else would catch it drifting.
#[gpui::test]
async fn test_the_pointer_maps_to_the_nearest_row_boundary(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇone\ntwo\nthree\n");
    cx.executor().run_until_parked();

    // `pixel_position_for` reports the middle of the row, not its top.
    let row_center = |cx: &mut EditorTestContext, row: u32| {
        cx.pixel_position_for(editor::DisplayPoint::new(
            editor::display_map::DisplayRow(row),
            0,
        ))
    };
    let line_height = row_center(&mut cx, 1).y - row_center(&mut cx, 0).y;

    let boundary_at = |cx: &mut EditorTestContext, position: gpui::Point<gpui::Pixels>| {
        cx.update_editor(|editor, _, _| {
            editor
                .buffer_row_boundary_at_position(position)
                .map(|row| row.0)
        })
    };

    // The upper half of a line maps to the boundary above it, the lower half
    // to the boundary below.
    for row in 0..4 {
        let center = row_center(&mut cx, row);
        let upper = gpui::point(center.x, center.y - line_height / 4.);
        let lower = gpui::point(center.x, center.y + line_height / 4.);
        assert_eq!(
            boundary_at(&mut cx, upper),
            Some(row),
            "the upper half of row {row} should target the boundary above it"
        );
        assert_eq!(
            boundary_at(&mut cx, lower),
            Some(row + 1),
            "the lower half of row {row} should target the boundary below it"
        );
    }

    // Below every line, so an image can be dropped past the end of the
    // document rather than only ever above some existing line.
    let below = row_center(&mut cx, 3);
    let below = gpui::point(below.x, below.y + line_height * 2.);
    assert_eq!(boundary_at(&mut cx, below), Some(4));
}

#[gpui::test]
async fn test_dragging_an_image_moves_its_whole_line(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇfirst

        ![shot](a.png)

        last
    "});
    cx.executor().run_until_parked();

    drop_image_on_row(&mut cx, 2, 0);

    pretty_assertions::assert_eq!(
        cx.buffer_text(),
        indoc::indoc! {"
            ![shot](a.png)

            first

            last
        "},
        "the image should have moved above the first line, taking one of the \
         blank lines that surrounded it rather than leaving both behind"
    );
}

#[gpui::test]
async fn test_dragging_an_image_down_lands_above_the_target_line(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇ![shot](a.png)
        one
        two
        three
    "});
    cx.executor().run_until_parked();

    // Rows shift up by one once the image line is cut, which the move has to
    // account for or the image lands a line short.
    drop_image_on_row(&mut cx, 0, 3);

    pretty_assertions::assert_eq!(
        cx.buffer_text(),
        indoc::indoc! {"
            one
            two

            ![shot](a.png)

            three
        "},
        "the image landed against its neighbours, which in markdown makes it \
         part of their paragraph instead of a block of its own"
    );
}

#[gpui::test]
async fn test_dragging_an_image_past_the_last_line_appends_it(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇ![shot](a.png)\none\ntwo");
    cx.executor().run_until_parked();

    // One past the last row is what `buffer_row_at_position` reports when the
    // pointer is below every line.
    drop_image_on_row(&mut cx, 0, 3);

    pretty_assertions::assert_eq!(cx.buffer_text(), "one\ntwo\n\n![shot](a.png)");
}

#[gpui::test]
async fn test_dragging_the_last_line_image_up_leaves_no_blank_line(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // No trailing newline, so the image's line has no newline of its own to
    // travel with; the one in front of it has to move instead.
    cx.set_state("ˇone\ntwo\n![shot](a.png)");
    cx.executor().run_until_parked();

    drop_image_on_row(&mut cx, 2, 0);

    pretty_assertions::assert_eq!(cx.buffer_text(), "![shot](a.png)\n\none\ntwo");
}

#[gpui::test]
async fn test_dropping_an_image_where_it_already_is_changes_nothing(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let original = indoc::indoc! {"
        one
        ![shot](a.png)
        two
    "};
    cx.set_state(&format!("ˇ{original}"));
    cx.executor().run_until_parked();

    // Landing above its own line, and above the line under it, are both where
    // the image already sits.
    drop_image_on_row(&mut cx, 1, 1);
    pretty_assertions::assert_eq!(cx.buffer_text(), original);
    drop_image_on_row(&mut cx, 1, 2);
    pretty_assertions::assert_eq!(cx.buffer_text(), original);
}

#[gpui::test]
async fn test_a_moved_image_stays_selected(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇone
        two
        ![shot](a.png)
    "});
    cx.executor().run_until_parked();

    drop_image_on_row(&mut cx, 2, 0);

    let selected_row = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.selected_image.clone())
            .map(|range| range.start.to_point(&snapshot).row)
    });
    assert_eq!(
        selected_row,
        Some(0),
        "the widget lost its selection border on drop, so its handles vanish \
         the moment it lands"
    );
}

#[test]
fn test_with_image_width_rewrites_alt() {
    assert_eq!(
        with_image_width("![alt](a.png)", 500).as_deref(),
        Some("![alt|500](a.png)")
    );
    assert_eq!(
        with_image_width("![alt|300](a.png)", 500).as_deref(),
        Some("![alt|500](a.png)")
    );
    assert_eq!(
        with_image_width("![alt|320x200](a.png)", 500).as_deref(),
        Some("![alt|500](a.png)")
    );
    assert_eq!(
        with_image_width("![](a.png)", 500).as_deref(),
        Some("![|500](a.png)")
    );
    assert_eq!(
        with_image_width("![ref style|300][img]", 500).as_deref(),
        Some("![ref style|500][img]")
    );
    // A pipe that is not a size suffix stays intact.
    assert_eq!(
        with_image_width("![a|b](a.png)", 500).as_deref(),
        Some("![a|b|500](a.png)")
    );
}

#[gpui::test]
async fn test_wikilinks_conceal(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        see [[CLAUDE]] and [[notes/plan|the plan]] here
        embed stays raw: ![[image.png]]
        code stays raw: `[[not a link]]`
    "});
    cx.executor().run_until_parked();
    let display = cx.display_text();
    assert!(
        display.contains("see CLAUDE and the plan here"),
        "{display}"
    );
    assert!(
        display.contains("embed stays raw: ![[image.png]]"),
        "{display}"
    );
    assert!(
        display.contains("code stays raw: [[not a link]]"),
        "{display}"
    );
}

#[gpui::test]
async fn test_wikilinks_become_click_targets(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        see [[CLAUDE]] and [[notes/plan|the plan]] and [[Note#Method]] here
    "});
    cx.executor().run_until_parked();
    let links: Vec<(String, String)> = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .expect("markdown buffer should produce markers")
            .inline
            .iter()
            .filter_map(|marker| match &marker.kind {
                InlineKind::Link {
                    destination: LinkDestination::Wikilink(target),
                    label,
                } => Some((target.to_string(), label.to_string())),
                _ => None,
            })
            .collect()
    });
    assert_eq!(
        links,
        vec![
            ("CLAUDE".to_string(), "CLAUDE".to_string()),
            ("notes/plan".to_string(), "the plan".to_string()),
            ("Note#Method".to_string(), "Note#Method".to_string()),
        ]
    );

    // The cursor next to a link hands back the raw markdown to edit.
    cx.set_state(indoc::indoc! {"
        plain line
        see [[CLAUDE]]ˇ and [[notes/plan|the plan]] here
    "});
    cx.executor().run_until_parked();
    let display = cx.display_text();
    assert!(
        display.contains("see [[CLAUDE]] and the plan here"),
        "{display}"
    );
}

#[gpui::test]
async fn test_markdown_links_become_click_targets(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        see [Schedule](schedule-fall-2026.md) and [the site](https://example.com) and <https://zed.dev>
        marked up [**bold** link](x.md) and [ref link][ref] and [empty]()
    "});
    cx.executor().run_until_parked();
    let links: Vec<(String, String)> = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .expect("markdown buffer should produce markers")
            .inline
            .iter()
            .filter_map(|marker| match &marker.kind {
                InlineKind::Link {
                    destination: LinkDestination::Markdown(destination),
                    label,
                } => Some((destination.to_string(), label.to_string())),
                _ => None,
            })
            .collect()
    });
    assert_eq!(
        links,
        vec![
            ("schedule-fall-2026.md".to_string(), "Schedule".to_string()),
            ("https://example.com".to_string(), "the site".to_string()),
            ("https://zed.dev".to_string(), "https://zed.dev".to_string()),
        ]
    );
    // Links that are not click targets still conceal their syntax.
    let display = cx.display_text();
    assert!(
        display.contains("see Schedule and the site and https://zed.dev"),
        "{display}"
    );
    assert!(
        display.contains("marked up bold link and ref link and empty"),
        "{display}"
    );
}

#[gpui::test]
async fn test_link_destinations_are_read_as_markdown(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for (source, expected) in [
        ("[a](<https://example.com>)", Some("https://example.com")),
        (
            "[b](<https://example.com/a b>)",
            Some("https://example.com/a b"),
        ),
        (
            "[c](<https://example.com/a)b>)",
            Some("https://example.com/a)b"),
        ),
        ("[d](<my notes/topic 1.md>)", Some("my notes/topic 1.md")),
        (
            "[e](<https://example.com/a%20b>)",
            Some("https://example.com/a%20b"),
        ),
        ("[f](<notes.md> \"title\")", Some("notes.md")),
        ("[g](foo\\_bar.md)", Some("foo_bar.md")),
        ("[h](a\\b.md)", Some("a\\b.md")),
        (
            "[i](https://a.b/?x=1&amp;y=2)",
            Some("https://a.b/?x=1&y=2"),
        ),
        (
            "[j](https://a.b/?x=1&copy=2)",
            Some("https://a.b/?x=1&copy=2"),
        ),
        ("[k](https://a.b/c_(d))", Some("https://a.b/c_(d)")),
        ("[l](<>)", None),
        ("![m](<my picture.png>)", Some("my picture.png")),
        ("![n](my%20picture.png)", Some("my%20picture.png")),
    ] {
        cx.set_state(&format!("ˇfirst\n\n{source}\n\nlast\n"));
        cx.executor().run_until_parked();
        let destination = cx.update_editor(|editor, _, cx| {
            let markers = extract_markers(editor, cx).expect("markdown has markers");
            let link = markers.inline.iter().find_map(|marker| match &marker.kind {
                InlineKind::Link {
                    destination: LinkDestination::Markdown(destination),
                    ..
                } => Some(destination.to_string()),
                _ => None,
            });
            link.or_else(|| {
                markers.blocks.iter().find_map(|block| match &block.kind {
                    BlockRenderKind::Image { destination, .. } => destination.clone(),
                    _ => None,
                })
            })
        });
        assert_eq!(destination.as_deref(), expected, "{source}");
    }
}

#[gpui::test]
async fn test_opening_a_url_encodes_only_its_spaces(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for (destination, opened) in [
        ("https://example.com/a b", "https://example.com/a%20b"),
        (
            "https://example.com/a%20b c",
            "https://example.com/a%20b%20c",
        ),
        ("https://example.com/a)b", "https://example.com/a)b"),
    ] {
        cx.update_editor(|_, window, cx| {
            let editor = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                open_markdown_link(&editor, destination, window, cx)
            });
        });
        cx.executor().run_until_parked();
        assert_eq!(cx.cx.opened_url().as_deref(), Some(opened));
    }
}

#[gpui::test]
fn test_remote_image_urls_encode_their_spaces(cx: &mut TestAppContext) {
    let image_cache = cx.update(|cx| RetainAllImageCache::new(cx));
    let source = resolve_image_source("https://example.com/a%20b c.png", None, &image_cache);
    let Some(ImageSource::Resource(Resource::Uri(uri))) = source else {
        panic!("a remote image is loaded by its address");
    };
    assert_eq!(uri.as_ref(), "https://example.com/a%20b%20c.png");
}

#[gpui::test]
async fn test_clicking_a_wikilink_opens_the_note(cx: &mut TestAppContext) {
    use project::Fs as _;

    init_test(cx);
    let fs = project::FakeFs::new(cx.executor());
    fs.create_dir("/vault".as_ref())
        .await
        .expect("failed to create the vault");
    fs.insert_file("/vault/Note.md", b"see [[Method]] here\n".to_vec())
        .await;
    fs.insert_file(
        "/vault/Method.md",
        b"# Method\n\n## Sampling\n\nWe sampled 40 participants.\n".to_vec(),
    )
    .await;
    let project = project::Project::test(fs.clone(), ["/vault".as_ref()], cx).await;
    let registry = project.read_with(cx, |project, _| project.languages().clone());
    registry.add(language::markdown_lang());
    registry.add(markdown_inline_lang());
    let (workspace, cx) = cx
        .add_window_view(|window, cx| workspace::Workspace::test_new(project.clone(), window, cx));

    let open = |name: &str, cx: &mut gpui::VisualTestContext| {
        let path = project
            .read_with(cx, |project, cx| {
                project.find_project_path(format!("/vault/{name}"), cx)
            })
            .expect("the note is in the vault");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_path(path, None, true, window, cx)
        })
    };
    let note = open("Note.md", cx)
        .await
        .expect("failed to open the note")
        .downcast::<Editor>()
        .expect("a markdown file opens in an editor");
    cx.run_until_parked();

    let active_file = |cx: &mut gpui::VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let editor = workspace.active_item_as::<Editor>(cx)?;
            let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
            Some(buffer.read(cx).file()?.path().as_unix_str().to_string())
        })
    };
    assert_eq!(active_file(cx).as_deref(), Some("Note.md"));

    // A plain click on the link opens its note.
    let link = note.downgrade();
    cx.update(|window, cx| open_wikilink(&link, "Method", window, cx));
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("Method.md"));

    // A heading link lands the cursor on that heading.
    cx.update(|window, cx| open_wikilink(&link, "Method#sampling", window, cx));
    cx.run_until_parked();
    let cursor = workspace.read_with(cx, |workspace, cx| {
        let editor = workspace
            .active_item_as::<Editor>(cx)
            .expect("an editor is active");
        let editor = editor.read(cx);
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor.selections.newest_anchor().head().to_point(&snapshot)
    });
    assert_eq!(cursor, Point::new(2, 0));

    // A name no note answers to leaves the reader where they are.
    cx.update(|window, cx| open_wikilink(&link, "Nowhere", window, cx));
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("Method.md"));

    // A markdown link resolves its path relative to the note, and a fragment
    // spelled as a slug still finds its heading.
    cx.update(|window, cx| open_markdown_link(&link, "Note.md", window, cx));
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("Note.md"));
    cx.update(|window, cx| open_markdown_link(&link, "./Method.md#sampling", window, cx));
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("Method.md"));
    let cursor = workspace.read_with(cx, |workspace, cx| {
        let editor = workspace
            .active_item_as::<Editor>(cx)
            .expect("an editor is active");
        let editor = editor.read(cx);
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor.selections.newest_anchor().head().to_point(&snapshot)
    });
    assert_eq!(cursor, Point::new(2, 0));

    // A path with no file behind it leaves the reader where they are.
    cx.update(|window, cx| open_markdown_link(&link, "Missing.md", window, cx));
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("Method.md"));

    // A web link goes to the browser, but an app link stays in the app: the
    // OS would hand zed:// to Zed, since Suzuri registers suzuri:// instead.
    cx.update(|window, cx| open_markdown_link(&link, "https://example.com", window, cx));
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com"));
    for app_link in ["zed://settings/theme", "suzuri://settings/theme"] {
        cx.update(|window, cx| open_markdown_link(&link, app_link, window, cx));
        cx.run_until_parked();
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com"));
    }
}

#[gpui::test]
async fn test_clicking_a_link_in_a_table_cell_opens_it(cx: &mut TestAppContext) {
    use project::Fs as _;

    init_test(cx);
    let fs = project::FakeFs::new(cx.executor());
    fs.create_dir("/vault".as_ref())
        .await
        .expect("failed to create the vault");
    fs.insert_file(
        "/vault/Note.md",
        indoc::indoc! {r"
            intro

            | Path | Wiki | Text |
            | --- | --- | --- |
            | [Methods](<notes/Method.md>) | [[Method\|Methods]] | plain words |
        "}
        .as_bytes()
        .to_vec(),
    )
    .await;
    fs.create_dir("/vault/notes".as_ref())
        .await
        .expect("failed to create the notes folder");
    fs.insert_file("/vault/notes/Method.md", b"# Method\n".to_vec())
        .await;
    let project = project::Project::test(fs.clone(), ["/vault".as_ref()], cx).await;
    let registry = project.read_with(cx, |project, _| project.languages().clone());
    registry.add(language::markdown_lang());
    registry.add(markdown_inline_lang());
    let (workspace, cx) = cx
        .add_window_view(|window, cx| workspace::Workspace::test_new(project.clone(), window, cx));

    let open_note = |cx: &mut gpui::VisualTestContext| {
        let path = project
            .read_with(cx, |project, cx| {
                project.find_project_path("/vault/Note.md", cx)
            })
            .expect("the note is in the vault");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_path(path, None, true, window, cx)
        })
    };
    let active_file = |cx: &mut gpui::VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let editor = workspace.active_item_as::<Editor>(cx)?;
            let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
            Some(buffer.read(cx).file()?.path().as_unix_str().to_string())
        })
    };
    let editing_a_cell = |note: &Entity<Editor>, cx: &mut gpui::VisualTestContext| {
        note.read_with(cx, |editor, _| {
            editor
                .addon::<LivePreviewAddon>()
                .and_then(|addon| addon.active_cell.as_ref())
                .is_some()
        })
    };
    // A press and release near the start of a cell's text, where a link
    // label begins.
    let click_cell = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        let cell = cx.debug_bounds(selector).expect("the cell is rendered");
        let position = gpui::point(
            cell.origin.x + gpui::px(14.),
            cell.origin.y + cell.size.height / 2.,
        );
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.simulate_mouse_down(position, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(position, gpui::MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };

    for selector in ["mdlp-cell-0-0", "mdlp-cell-0-1"] {
        let note = open_note(cx)
            .await
            .expect("failed to open the note")
            .downcast::<Editor>()
            .expect("a markdown file opens in an editor");
        cx.run_until_parked();
        assert_eq!(active_file(cx).as_deref(), Some("Note.md"));

        click_cell(selector, cx);
        assert_eq!(
            active_file(cx).as_deref(),
            Some("notes/Method.md"),
            "clicking the link in {selector} opens its note"
        );
        assert!(
            !editing_a_cell(&note, cx),
            "a link click leaves {selector} rendered"
        );
    }

    // A press on a cell's plain text still opens the cell for editing.
    let note = open_note(cx)
        .await
        .expect("failed to open the note")
        .downcast::<Editor>()
        .expect("a markdown file opens in an editor");
    cx.run_until_parked();
    click_cell("mdlp-cell-0-2", cx);
    assert_eq!(active_file(cx).as_deref(), Some("Note.md"));
    assert!(
        editing_a_cell(&note, cx),
        "a press on plain text opens the cell editor"
    );

    // So does a press beside the label of a cell holding only a link.
    note.update(cx, |editor, cx| {
        commit_active_cell(editor, cx);
    });
    cx.run_until_parked();
    assert!(!editing_a_cell(&note, cx));
    let cell = cx
        .debug_bounds("mdlp-cell-0-0")
        .expect("the cell is rendered");
    let beside_label = gpui::point(
        cell.origin.x + cell.size.width - gpui::px(12.),
        cell.origin.y + cell.size.height / 2.,
    );
    cx.simulate_mouse_move(beside_label, None, Modifiers::none());
    cx.simulate_mouse_down(beside_label, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(beside_label, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("Note.md"));
    assert!(
        editing_a_cell(&note, cx),
        "a press beside a link opens the cell editor"
    );
}

#[gpui::test]
async fn test_clicking_a_link_in_a_callout_or_embed_opens_it(cx: &mut TestAppContext) {
    use project::Fs as _;

    init_test(cx);
    let fs = project::FakeFs::new(cx.executor());
    for folder in ["/vault", "/vault/sub"] {
        fs.create_dir(folder.as_ref())
            .await
            .expect("failed to create a vault folder");
    }
    fs.insert_file(
        "/vault/Note.md",
        indoc::indoc! {"
            intro

            > [!note] Links
            > [[Method]] is how we did it.

            ![[Embedded]]
        "}
        .as_bytes()
        .to_vec(),
    )
    .await;
    fs.insert_file("/vault/Method.md", b"# Method\n".to_vec())
        .await;
    fs.insert_file("/vault/Local.md", b"# Wrong folder\n".to_vec())
        .await;
    fs.insert_file(
        "/vault/sub/Embedded.md",
        b"[Local](Local.md) sits beside this note.\n\n## Part\n".to_vec(),
    )
    .await;
    fs.insert_file("/vault/sub/Local.md", b"# Local\n".to_vec())
        .await;
    let project = project::Project::test(fs.clone(), ["/vault".as_ref()], cx).await;
    let registry = project.read_with(cx, |project, _| project.languages().clone());
    registry.add(language::markdown_lang());
    registry.add(markdown_inline_lang());
    let (workspace, cx) = cx
        .add_window_view(|window, cx| workspace::Workspace::test_new(project.clone(), window, cx));

    let open_note = |cx: &mut gpui::VisualTestContext| {
        let path = project
            .read_with(cx, |project, cx| {
                project.find_project_path("/vault/Note.md", cx)
            })
            .expect("the note is in the vault");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_path(path, None, true, window, cx)
        })
    };
    let active_file = |cx: &mut gpui::VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let editor = workspace.active_item_as::<Editor>(cx)?;
            let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
            Some(buffer.read(cx).file()?.path().as_unix_str().to_string())
        })
    };
    // The body's first line starts with a link, just below the row the
    // selector names.
    let click_below = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        let row = cx.debug_bounds(selector).expect("the row is rendered");
        let position = gpui::point(
            row.origin.x + gpui::px(10.),
            row.origin.y + row.size.height + gpui::px(14.),
        );
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.simulate_mouse_down(position, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(position, gpui::MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };

    // A wikilink in a callout opens its note.
    open_note(cx).await.expect("failed to open the note");
    cx.run_until_parked();
    click_below("mdlp-callout-title-Links", cx);
    assert_eq!(active_file(cx).as_deref(), Some("Method.md"));

    // A relative link in an embedded note resolves beside that note, not
    // beside the note embedding it.
    let note = open_note(cx)
        .await
        .expect("failed to open the note")
        .downcast::<Editor>()
        .expect("a markdown file opens in an editor");
    cx.run_until_parked();
    click_below("mdlp-embed-header-Embedded", cx);
    assert_eq!(active_file(cx).as_deref(), Some("sub/Local.md"));

    // A heading-only link in an embed names a heading of the embedded note.
    let embedded = std::path::Path::new("/vault/sub/Embedded.md");
    cx.update(|window, cx| {
        open_rendered_link(&note.downgrade(), "#part", Some(embedded), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(active_file(cx).as_deref(), Some("sub/Embedded.md"));
    let cursor = workspace.read_with(cx, |workspace, cx| {
        let editor = workspace
            .active_item_as::<Editor>(cx)
            .expect("an editor is active");
        let editor = editor.read(cx);
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor.selections.newest_anchor().head().to_point(&snapshot)
    });
    assert_eq!(cursor, Point::new(2, 0));
}

#[test]
fn test_wikilink_link_text() {
    assert_eq!(
        wikilink_link_text("[[Method]]"),
        "[Method](<suzuri-wikilink:Method>)"
    );
    assert_eq!(
        wikilink_link_text(r"see [[Method#Sampling\|the method]] here"),
        "see [the method](<suzuri-wikilink:Method#Sampling>) here"
    );
    // What link syntax cannot carry stays the plain display text.
    assert_eq!(wikilink_link_text("[[a>b]]"), "a>b");
    assert_eq!(wikilink_link_text("[[note|x]y]]"), "x]y");
    assert_eq!(wikilink_link_text("`[[literal]]`"), "`[[literal]]`");
    assert_eq!(wikilink_link_text("![[embed.png]]"), "![[embed.png]]");
}

#[test]
fn test_heading_slug() {
    assert_eq!(heading_slug("my heading"), "my-heading");
    assert_eq!(heading_slug("fall 2026 -- schedule!"), "fall-2026-schedule");
    assert_eq!(heading_slug("  spaced  "), "spaced");
}

#[gpui::test]
async fn test_obsidian_image_embed_renders_as_block(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        ![[photo.png]]
        ![[photo.png|640]]
        inline stays raw: ![[photo.png]]
        ![[Some Note]]
    "});
    cx.executor().run_until_parked();

    // The two standalone image embeds render as image blocks, and the note
    // embed as a transclusion card; only the inline embed stays raw.
    assert_eq!(applied_block_count(&mut cx), 3);
    let display = cx.display_text();
    assert!(
        display.contains("inline stays raw: ![[photo.png]]"),
        "{display}"
    );

    let image_blocks = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .expect("markdown buffer should produce markers")
            .blocks
            .iter()
            .filter(|block| matches!(block.kind, BlockRenderKind::Image { .. }))
            .count()
    });
    assert_eq!(
        image_blocks, 2,
        "an image target must not become a note embed"
    );
}

#[gpui::test]
async fn test_citations_conceal(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        a claim [@doe2020] here
        grouped [see @smith2019, p. 33; also @lee2021] here
        a [label](https://example.com) link stays a link
        code stays raw: `[@nope]`
        not citations: [plain] and [me@example.com]
    "});
    cx.executor().run_until_parked();
    let display = cx.display_text();
    assert!(display.contains("a claim @doe2020 here"), "{display}");
    assert!(
        display.contains("grouped see @smith2019, p. 33; also @lee2021 here"),
        "{display}"
    );
    assert!(display.contains("a label link stays a link"), "{display}");
    assert!(display.contains("code stays raw: [@nope]"), "{display}");
    assert!(
        display.contains("not citations: [plain] and [me@example.com]"),
        "{display}"
    );

    // The three keys across the two citation groups carry the citation
    // highlight; the email and the link do not.
    let citation_ranges = cx.update_editor(|editor, _, cx| {
        editor
            .text_highlights(HighlightKey::MarkdownLivePreview(CITATION), cx)
            .map_or(0, |(_, ranges)| ranges.len())
    });
    assert_eq!(citation_ranges, 3);
}

#[gpui::test]
async fn test_citation_reveals_on_touch(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        plain line
        a claim [@doe2020] with **bold** afterˇ
    "});
    cx.executor().run_until_parked();
    assert!(
        cx.display_text()
            .contains("a claim @doe2020 with bold after"),
        "{}",
        cx.display_text()
    );

    // Cursor inside the citation reveals its brackets, per-token: the bold
    // further along the line stays rendered.
    cx.set_state(indoc::indoc! {"
        plain line
        a claim [@doeˇ2020] with **bold** after
    "});
    cx.executor().run_until_parked();
    assert!(
        cx.display_text()
            .contains("a claim [@doe2020] with bold after"),
        "{}",
        cx.display_text()
    );
}

#[gpui::test]
async fn test_table_structure_extraction(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | Left | Center | Right |
        |:-----|:------:|------:|
        | a    |   b    |     c |
        | d    |   e    |     f |
    "});
    cx.executor().run_until_parked();
    let (structure, cell_texts) = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let markers = extract_markers(editor, cx).unwrap();
        let structure = markers
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(structure) => Some(structure.clone()),
                _ => None,
            })
            .expect("table structure");
        let texts: Vec<String> = structure
            .cells_in_order()
            .iter()
            .map(|range| {
                let start = range.start.to_offset(&snapshot);
                let end = range.end.to_offset(&snapshot);
                snapshot
                    .text_for_range(start..end)
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .collect();
        (structure, texts)
    });
    assert_eq!(structure.header.len(), 3);
    assert_eq!(structure.rows.len(), 2);
    assert_eq!(
        structure.alignments,
        vec![
            CellAlignment::Left,
            CellAlignment::Center,
            CellAlignment::Right
        ]
    );
    assert_eq!(
        cell_texts,
        vec!["Left", "Center", "Right", "a", "b", "c", "d", "e", "f"]
    );

    // Empty cells omitted from the syntax tree are padded to a rectangle.
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B | C |
        |---|---|---|
        | 1 |   | 3 |
        |   | 2 |   |
    "});
    cx.executor().run_until_parked();
    let structure = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(structure) => Some(structure.clone()),
                _ => None,
            })
            .expect("table structure")
    });
    assert_eq!(structure.header.len(), 3);
    assert!(structure.rows.iter().all(|row| row.len() == 3));
    // Empty cells sit between pipes, so they are real editable ranges with
    // correct column identity — never sentinels shifted to the row's end.
    let row_texts: Vec<Vec<String>> = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        structure
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        assert!(cell.start != Anchor::Min, "unexpected sentinel cell");
                        let start = cell.start.to_offset(&snapshot);
                        let end = cell.end.to_offset(&snapshot);
                        snapshot
                            .text_for_range(start..end)
                            .collect::<String>()
                            .trim()
                            .to_string()
                    })
                    .collect()
            })
            .collect()
    });
    assert_eq!(row_texts, vec![vec!["1", "", "3"], vec!["", "2", ""]]);
}

#[gpui::test]
async fn test_table_structural_changes(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | 1 | 2 |
    "});
    cx.executor().run_until_parked();
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table")
    });
    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(editor, &range, TableStructuralChange::AddColumn, cx);
    });
    cx.executor().run_until_parked();
    assert!(
        cx.buffer_text().contains("| A | B |   |"),
        "{}",
        cx.buffer_text()
    );

    // Reuse the now-stale range on purpose: structural ops must re-resolve the
    // table from the live tree, since widget closures outlive edits.
    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(editor, &range, TableStructuralChange::AddRow, cx);
    });
    cx.executor().run_until_parked();
    let text = cx.buffer_text();
    let table_lines: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(table_lines.len(), 4, "{text}");
    assert!(
        text.lines()
            .filter(|line| line.starts_with('|'))
            .all(|line| line.matches('|').count() == 4),
        "every table line should have 3 columns after the changes: {text}"
    );
    assert_eq!(table_lines.len(), 4, "{text}");
}

#[gpui::test]
async fn test_add_row_no_outer_pipes(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        Name | Value
        --- | ---
        alpha | 1
        beta | 2

        after
    "});
    cx.executor().run_until_parked();
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table")
    });
    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(editor, &range, TableStructuralChange::AddRow, cx);
    });
    cx.executor().run_until_parked();
    let text = cx.buffer_text();
    let table_lines: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(
        table_lines,
        vec![
            "| Name | Value |",
            "| --- | --- |",
            "| alpha | 1 |",
            "| beta | 2 |",
            "|   |   |",
        ],
        "full text: {text:?}"
    );
    assert!(
        text.contains("\n\nafter"),
        "must not eat the blank line: {text:?}"
    );
}

#[gpui::test]
async fn test_rapid_structural_changes_between_reparses(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | 1 | 2 |
    "});
    cx.executor().run_until_parked();
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table")
    });
    // Two clicks in quick succession: no run_until_parked between them, so
    // the second acts before any reparse — it must still resolve the table
    // from live text instead of the stale tree.
    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(editor, &range, TableStructuralChange::AddRow, cx);
        apply_table_structural_change(editor, &range, TableStructuralChange::AddRow, cx);
        apply_table_structural_change(editor, &range, TableStructuralChange::AddColumn, cx);
    });
    cx.executor().run_until_parked();
    let text = cx.buffer_text();
    let table_lines: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(
        table_lines,
        vec![
            "| A | B |   |",
            "| --- | --- | --- |",
            "| 1 | 2 |   |",
            "|   |   |   |",
            "|   |   |   |",
        ],
        "full text: {text:?}"
    );
}

#[gpui::test]
async fn test_add_row_extends_widget_over_empty_row(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇMinimal table without outer pipes:

        Name | Value
        --- | ---
        alpha | 1
        beta | 2

        Table with empty cells:
    "});
    cx.executor().run_until_parked();
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table")
    });
    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(editor, &range, TableStructuralChange::AddRow, cx);
    });
    cx.executor().run_until_parked();
    // tree-sitter-md errors on the all-empty row and ends its table node
    // early; the widget must still span the full textual table.
    let tables: Vec<(u32, u32, usize)> = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockRenderKind::Table(structure) => Some((
                    block.range.start.to_point(&snapshot).row,
                    block.range.end.to_point(&snapshot).row,
                    structure.rows.len(),
                )),
                _ => None,
            })
            .collect()
    });
    assert_eq!(tables, vec![(2, 6, 3)], "text: {:?}", cx.buffer_text());
}

#[gpui::test]
async fn test_table_reveals_only_via_button(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | 1 | 2 |
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // Cursor inside the table does NOT reveal its source.
    cx.set_state(indoc::indoc! {"
        plain line

        | A | B |
        | --- | --- |
        | 1 |ˇ 2 |
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // Marking the block explicitly revealed (what the `</>` button does)
    // removes the widget while the cursor stays inside.
    cx.update_editor(|editor, _, cx| {
        let range = extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table");
        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
            addon.source_revealed = Some(range);
        }
        apply_decorations(editor, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);

    // Moving the cursor out re-renders the widget and clears the reveal.
    cx.set_state(indoc::indoc! {"
        plain lineˇ

        | A | B |
        | --- | --- |
        | 1 | 2 |
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    let cleared = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.source_revealed.clone())
            .is_none()
    });
    assert!(
        cleared,
        "reveal must clear when the selection leaves the block"
    );
}

#[gpui::test]
async fn test_move_and_delete_rows_columns(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B | C |
        | --- | --- | --- |
        | 1 | 2 | 3 |
        | x | y | z |
    "});
    cx.executor().run_until_parked();
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table")
    });
    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(
            editor,
            &range,
            TableStructuralChange::MoveRow { from: 0, to: 1 },
            cx,
        );
    });
    cx.executor().run_until_parked();
    assert!(
        cx.buffer_text().contains("| x | y | z |\n| 1 | 2 | 3 |"),
        "{}",
        cx.buffer_text()
    );

    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(
            editor,
            &range,
            TableStructuralChange::MoveColumn { from: 0, to: 2 },
            cx,
        );
    });
    cx.executor().run_until_parked();
    // Move semantics: remove+insert (drag across positions), not swap.
    assert!(
        cx.buffer_text().contains("| B | C | A |"),
        "{}",
        cx.buffer_text()
    );

    cx.update_editor(|editor, _, cx| {
        apply_table_structural_change(editor, &range, TableStructuralChange::DeleteRow(1), cx);
        apply_table_structural_change(editor, &range, TableStructuralChange::DeleteColumn(1), cx);
    });
    cx.executor().run_until_parked();
    let text = cx.buffer_text();
    assert!(text.contains("| B | A |"), "{text}");
    assert!(text.contains("| y | x |"), "{text}");
    assert!(
        !text.contains("| 1 |"),
        "deleted row should be gone: {text}"
    );
}

#[gpui::test]
async fn test_copy_and_cut_selected_table_unit(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | one | a \\| b |
        | two | 2 |
    "});
    cx.executor().run_until_parked();
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Table(_) => Some(block.range.clone()),
                _ => None,
            })
            .expect("table")
    });
    let select = |cx: &mut EditorTestContext, unit: TableUnit| {
        let table_range = range.clone();
        cx.update_editor(|editor, _, _| {
            editor
                .addon_mut::<LivePreviewAddon>()
                .unwrap()
                .selected_table_unit = Some(TableUnitSelection { table_range, unit });
        });
    };
    let clipboard = |cx: &mut EditorTestContext| {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    };

    select(&mut cx, TableUnit::Row(0));
    cx.dispatch_action(editor::actions::Copy);
    assert_eq!(clipboard(&mut cx), "one\ta | b");

    select(&mut cx, TableUnit::Column(1));
    cx.dispatch_action(editor::actions::Copy);
    assert_eq!(clipboard(&mut cx), "B\na | b\n2");

    select(&mut cx, TableUnit::Row(1));
    cx.dispatch_action(editor::actions::Cut);
    cx.executor().run_until_parked();
    assert_eq!(clipboard(&mut cx), "two\t2");
    let text = cx.buffer_text();
    assert!(!text.contains("two"), "cut row should be gone: {text}");
    assert!(text.contains("| one |"), "{text}");
}

#[gpui::test]
async fn test_drag_across_cells_selects_copies_and_clears(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | one | a \\| b |
        | two | 2 |
    "});
    cx.executor().run_until_parked();
    let bounds = |cx: &mut EditorTestContext, selector: &'static str| {
        cx.cx.debug_bounds(selector).expect("cell rendered")
    };

    // A click without a drag still edits the cell.
    let first = bounds(&mut cx, "mdlp-cell-h-0").center();
    cx.cx
        .simulate_mouse_down(first, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx
        .simulate_mouse_up(first, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, _| {
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        assert!(addon.active_cell.is_some(), "click should edit the cell");
        assert!(addon.selected_cells.is_none());
    });

    let from = bounds(&mut cx, "mdlp-cell-h-0").center();
    let to = bounds(&mut cx, "mdlp-cell-0-1").center();
    cx.cx
        .simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx
        .simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    // Shrinking back over an already-highlighted cell still moves the head.
    let shrink_to = bounds(&mut cx, "mdlp-cell-h-1").center();
    cx.cx
        .simulate_mouse_move(shrink_to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, _| {
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        let selection = addon.selected_cells.as_ref().expect("cells selected");
        assert_eq!(selection.head, (0, 1));
    });
    cx.cx
        .simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx
        .simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, _| {
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        assert!(
            addon.active_cell.is_none(),
            "dragging out should end editing"
        );
        let selection = addon.selected_cells.as_ref().expect("cells selected");
        assert_eq!((selection.anchor, selection.head), ((0, 0), (1, 1)));
    });

    cx.dispatch_action(editor::actions::Copy);
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default(),
        "A\tB\none\ta | b"
    );

    cx.dispatch_action(editor::actions::Delete);
    cx.executor().run_until_parked();
    let text = cx.buffer_text();
    assert!(!text.contains("one"), "{text}");
    assert!(!text.contains("| A |"), "{text}");
    assert!(
        text.contains("| two | 2 |"),
        "untouched row must stay: {text}"
    );

    // Moving with the button up after the release must not select.
    cx.dispatch_action(editor::actions::Cancel);
    let elsewhere = bounds(&mut cx, "mdlp-cell-1-0").center();
    cx.cx
        .simulate_mouse_move(elsewhere, None, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, _| {
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        assert!(addon.selected_cells.is_none());
        assert!(addon.cell_press.is_none(), "mouse up clears the press");
    });
}

#[gpui::test]
async fn test_drag_row_reorders_via_mouse(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | one | 1 |
        | two | 2 |
    "});
    cx.executor().run_until_parked();

    let handle = cx
        .cx
        .debug_bounds("mdlp-row-handle-0")
        .expect("row handle rendered");
    let target = cx
        .cx
        .debug_bounds("mdlp-cell-1-0")
        .expect("target cell rendered");

    let start = handle.center();
    cx.cx
        .simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    // Cross the drag threshold, then hover the target row.
    cx.cx.simulate_mouse_move(
        start + gpui::point(gpui::px(0.), gpui::px(6.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let below_target = target.center() + gpui::point(gpui::px(0.), target.size.height * 0.3);
    cx.cx.simulate_mouse_move(
        below_target,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();

    let (drag_active, source_set, boundary_set) = cx.update_editor(|editor, _, cx| {
        let addon = editor.addon::<LivePreviewAddon>().expect("addon");
        (
            cx.has_active_drag(),
            addon.drag_source.as_ref().map(|s| s.unit),
            addon.drop_boundary.as_ref().map(|(_, boundary)| *boundary),
        )
    });
    assert!(
        drag_active,
        "drag should be active after moving past threshold"
    );
    assert_eq!(
        source_set,
        Some(TableUnit::Row(0)),
        "source should be recorded"
    );
    assert_eq!(
        boundary_set,
        Some(TableBoundary::Row(2)),
        "lower half of row 1 should target the boundary below it"
    );

    cx.cx.simulate_mouse_up(
        below_target,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();

    let text = cx.buffer_text();
    let rows: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(
        rows,
        vec!["| A | B |", "| --- | --- |", "| two | 2 |", "| one | 1 |"],
        "rows should be reordered by the drop: {text:?}"
    );
}

// Also pins that GPUI hit-testing intersects a hitbox with the content mask
// active when it was inserted, which is what keeps gutter clicks off blocks.
#[gpui::test]
async fn test_horizontally_scrolled_block_stays_behind_gutter(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let long_line = "y".repeat(400);
    let wide_cell = "x".repeat(80);
    cx.set_state(&format!(
        "ˇ{long_line}\n\n| {wide_cell} | B |\n| --- | --- |\n| {wide_cell} | 1 |\n"
    ));
    cx.update_editor(|editor, _, cx| {
        editor.set_soft_wrap_mode(language::language_settings::SoftWrap::None, cx);
    });
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        editor.set_scroll_position(gpui::point(40., 0.), window, cx);
    });
    cx.executor().run_until_parked();

    let editor_bounds = cx
        .update_editor(|editor, _, _| editor.last_bounds().copied())
        .expect("editor laid out");
    let cell = cx
        .cx
        .debug_bounds("mdlp-cell-0-0")
        .expect("table cell rendered");
    let in_gutter = gpui::point(editor_bounds.left() + gpui::px(1.), cell.center().y);
    assert!(
        cell.contains(&in_gutter),
        "scrolling should slide the cell under the gutter: cell {cell:?}, editor {editor_bounds:?}"
    );

    cx.cx
        .simulate_mouse_down(in_gutter, gpui::MouseButton::Left, Modifiers::none());
    cx.executor().run_until_parked();
    let editing_cell = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .is_some_and(|addon| addon.active_cell.is_some())
    });
    assert!(
        !editing_cell,
        "a click on the gutter must not reach the block scrolled behind it"
    );
}

#[gpui::test]
async fn test_drag_row_drop_anywhere_on_table(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | one | 1 |
        | two | 2 |
    "});
    cx.executor().run_until_parked();

    let handle = cx
        .cx
        .debug_bounds("mdlp-row-handle-0")
        .expect("row handle rendered");
    let target_cell = cx
        .cx
        .debug_bounds("mdlp-cell-1-0")
        .expect("target cell rendered");
    let target_handle = cx
        .cx
        .debug_bounds("mdlp-row-handle-1")
        .expect("target row handle rendered");

    let start = handle.center();
    cx.cx
        .simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx.simulate_mouse_move(
        start + gpui::point(gpui::px(0.), gpui::px(6.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    // Hover the target row's lower half (tracks the below-boundary), then
    // drift onto the row HANDLE and release there — like a user following
    // the pill column.
    cx.cx.simulate_mouse_move(
        target_cell.center() + gpui::point(gpui::px(0.), target_cell.size.height * 0.3),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let handle_lower =
        target_handle.center() + gpui::point(gpui::px(0.), target_handle.size.height * 0.3);
    cx.cx.simulate_mouse_move(
        handle_lower,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.cx.simulate_mouse_up(
        handle_lower,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();

    let text = cx.buffer_text();
    let rows: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(
        rows,
        vec!["| A | B |", "| --- | --- |", "| two | 2 |", "| one | 1 |"],
        "release anywhere over the table should still apply the tracked drop: {text:?}"
    );
}

#[gpui::test]
async fn test_drag_column_release_on_handle_strip(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | one | 1 |
    "});
    cx.executor().run_until_parked();

    let source = cx
        .cx
        .debug_bounds("mdlp-column-handle-0")
        .expect("column handle rendered");
    let target = cx
        .cx
        .debug_bounds("mdlp-column-handle-1")
        .expect("second column handle rendered");

    let start = source.center();
    cx.cx
        .simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx.simulate_mouse_move(
        start + gpui::point(gpui::px(6.), gpui::px(0.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let right_half = target.center() + gpui::point(target.size.width * 0.3, gpui::px(0.));
    cx.cx
        .simulate_mouse_move(right_half, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx
        .simulate_mouse_up(right_half, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();

    let text = cx.buffer_text();
    assert!(
        text.contains("| B | A |"),
        "dragging a column along the handle strip should reorder: {text:?}"
    );
}

#[gpui::test]
async fn test_drag_survives_mid_gesture_repaint(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B |
        | --- | --- |
        | one | 1 |
        | two | 2 |
    "});
    cx.executor().run_until_parked();

    let handle = cx
        .cx
        .debug_bounds("mdlp-row-handle-0")
        .expect("row handle rendered");
    let target = cx
        .cx
        .debug_bounds("mdlp-cell-1-0")
        .expect("target cell rendered");

    let start = handle.center();
    cx.cx
        .simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    // A repaint lands between press and first movement (cursor blink, agent
    // panel updates, etc.) — the armed gesture must survive it.
    cx.update_editor(|_, _, cx| cx.notify());
    cx.executor().run_until_parked();
    cx.cx.simulate_mouse_move(
        start + gpui::point(gpui::px(0.), gpui::px(6.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.update_editor(|_, _, cx| cx.notify());
    cx.executor().run_until_parked();
    let below_target = target.center() + gpui::point(gpui::px(0.), target.size.height * 0.3);
    cx.cx.simulate_mouse_move(
        below_target,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.cx.simulate_mouse_up(
        below_target,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();

    let text = cx.buffer_text();
    let rows: Vec<&str> = text.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(
        rows,
        vec!["| A | B |", "| --- | --- |", "| two | 2 |", "| one | 1 |"],
        "drag should survive repaints mid-gesture: {text:?}"
    );
}

#[gpui::test]
async fn test_drag_column_between_others(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | A | B | C |
        | --- | --- | --- |
        | 1 |   | 3 |
    "});
    cx.executor().run_until_parked();

    let source = cx
        .cx
        .debug_bounds("mdlp-column-handle-0")
        .expect("column handle rendered");
    let target = cx
        .cx
        .debug_bounds("mdlp-cell-h-2")
        .expect("header C rendered");

    let start = source.center();
    cx.cx
        .simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx.simulate_mouse_move(
        start + gpui::point(gpui::px(6.), gpui::px(0.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    // Left half of column C targets the boundary between B and C.
    let left_half = target.center() - gpui::point(target.size.width * 0.3, gpui::px(0.));
    cx.cx
        .simulate_mouse_move(left_half, gpui::MouseButton::Left, gpui::Modifiers::none());
    let boundary = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.drop_boundary.as_ref().map(|(_, boundary)| *boundary))
    });
    assert_eq!(
        boundary,
        Some(TableBoundary::Column(2)),
        "left half of C should target the B|C boundary"
    );
    cx.cx
        .simulate_mouse_up(left_half, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();

    let text = cx.buffer_text();
    assert!(
        text.contains("| B | A | C |"),
        "A dropped between B and C: {text:?}"
    );
}

#[gpui::test]
async fn test_table_cell_wraps_long_content(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | Field | Path |
        | --- | --- |
        | Curriculum vitae | `~/Documents/CV/HarryWang-CV-Oct-2025.pdf` or enter `https://harrywang.me` in the website field, then attach the same file again so the archive copy stays in sync |
        | Report | x |
    "});
    cx.executor().run_until_parked();

    let long = cx
        .cx
        .debug_bounds("mdlp-cell-0-1")
        .expect("long cell rendered");
    let short = cx
        .cx
        .debug_bounds("mdlp-cell-1-1")
        .expect("short cell rendered");

    assert!(
        long.size.height > short.size.height,
        "long cell content must wrap inside its column and grow the row, got long={:?} short={:?}",
        long.size,
        short.size
    );
}

#[gpui::test]
async fn test_inline_math_conceals_and_reveals(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // Off-cursor, the whole `$...$` construct is concealed behind one widget.
    cx.set_state(indoc::indoc! {"
        ˇplain line
        energy is $E = mc^2$ here
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            energy is ⋯ here
        "}
    );

    // Cursor inside the formula reveals the LaTeX for editing.
    cx.set_state(indoc::indoc! {"
        plain line
        energy is $E = mˇc^2$ here
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            energy is $E = mc^2$ here
        "}
    );

    // Cursor elsewhere on the same line does not reveal it.
    cx.set_state(indoc::indoc! {"
        plain line
        energy iˇs $E = mc^2$ here
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            energy is ⋯ here
        "}
    );
}

#[gpui::test]
async fn test_tall_inline_math_grows_its_row(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    let math_row_heights = |cx: &mut EditorTestContext| {
        cx.update_editor(|editor, _, cx| {
            let display = editor.display_snapshot(cx);
            (0..4)
                .map(|row| {
                    display
                        .line_style_for_row(editor::display_map::DisplayRow(row))
                        .map(|style| style.line_height)
                })
                .collect::<Vec<_>>()
        })
    };

    // A matrix is several rows tall; unless its row grows, the image paints
    // over the lines above and below it.
    cx.set_state(indoc::indoc! {r"
        ˇplain line
        $\begin{bmatrix} a \\ b \\ c \\ d \end{bmatrix}$
        short $E = mc^2$ here
        last line
    "});
    cx.executor().run_until_parked();
    let heights = math_row_heights(&mut cx);
    assert!(
        heights[1].is_some_and(|height| height > 2.0),
        "the matrix row must grow to hold it: {heights:?}"
    );
    assert_eq!(
        [heights[0], heights[2], heights[3]],
        [None, None, None],
        "rows without tall math keep the base height"
    );

    // Revealed for editing, the formula is one line of LaTeX again.
    cx.set_state(indoc::indoc! {r"
        plain line
        $\begin{bmatrix} aˇ \\ b \\ c \\ d \end{bmatrix}$
        short $E = mc^2$ here
        last line
    "});
    cx.executor().run_until_parked();
    assert_eq!(math_row_heights(&mut cx), [None, None, None, None]);
}

#[gpui::test]
async fn test_inline_math_requires_tight_delimiters(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // Following Obsidian, `$` with whitespace immediately inside is not math,
    // so dollar amounts in prose stay prose.
    cx.set_state(indoc::indoc! {"
        ˇplain line
        $ a = b $
        it costs $5 and $10 today
        between $5/$6 and $7
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            $ a = b $
            it costs $5 and $10 today
            between $5/$6 and $7
        "}
    );
}

#[gpui::test]
async fn test_display_math_renders_as_block(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        ˇplain line

        $$ a = b $$
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // The delimiters on their own lines — the common research-note format.
    cx.set_state(indoc::indoc! {"
        ˇplain line

        $$
        a = b
        $$
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    assert!(
        !cx.display_text().contains("a = b"),
        "multi-line display math should be replaced by its widget: {}",
        cx.display_text()
    );

    // Mid-line display math cannot replace its lines without swallowing the
    // surrounding text, so it renders inline instead.
    cx.set_state(indoc::indoc! {"
        ˇplain line
        before $$ a = b $$ after
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            before ⋯ after
        "}
    );
}

#[gpui::test]
async fn test_failed_display_math_keeps_the_renderer_message(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // A double `_` is an error in strict LaTeX; this is #83's repro.
    cx.set_state(indoc::indoc! {r"
        ˇplain line

        $$E(\text{Survived}) = \text{__ENTROPY__}$$
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    let messages = cx.update(|_, cx| {
        cx.try_global::<MathCache>()
            .map(|cache| {
                cache
                    .entries
                    .values()
                    .filter_map(|entry| match entry {
                        MathEntry::Failed { message } => Some(message.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    assert_eq!(messages.len(), 1, "expected one failed formula");
    // The tooltip shows this, so it must be the parser's explanation rather
    // than the context label that only names the failing stage.
    assert!(
        !messages[0].is_empty() && !messages[0].contains("parsing LaTeX math"),
        "unexpected failure message: {}",
        messages[0]
    );
}

#[gpui::test]
async fn test_display_math_keeps_rendering_while_editing(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // Cursor inside the formula: the source is revealed, but the rendered
    // widget stays as a block below it instead of disappearing, so the
    // typeset result remains visible while editing (Obsidian behavior).
    cx.set_state(indoc::indoc! {"
        plain line

        $$ a =ˇ b $$
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    assert!(
        cx.display_text().contains("$$ a = b $$"),
        "revealed display math must show its source: {}",
        cx.display_text()
    );

    // Cursor back outside: the block replaces the source lines again.
    cx.set_state(indoc::indoc! {"
        plainˇ line

        $$ a = b $$
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    assert!(
        !cx.display_text().contains("$$ a = b $$"),
        "unrevealed display math must not show its source: {}",
        cx.display_text()
    );
}

#[gpui::test]
async fn test_bracket_inline_math_conceals_and_reveals(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // LLMs write `\(...\)`, usually padded, which renders like `$...$`.
    cx.set_state(indoc::indoc! {r"
        ˇplain line
        energy is \(E = mc^2\) here
        padded \( a + b \) too
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            energy is ⋯ here
            padded ⋯ too
        "}
    );

    cx.set_state(indoc::indoc! {r"
        plain line
        energy is \(E = mˇc^2\) here
        padded \( a + b \) too
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {r"
            plain line
            energy is \(E = mc^2\) here
            padded ⋯ too
        "}
    );
}

#[gpui::test]
async fn test_bracket_math_in_headings_and_after_stray_escapes(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {r"
        ˇplain line
        ## Solving \(ax^2\)
        a \[x] then \(y\)
        \(1) see \(z\)
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {r"
            plain line
            Solving ⋯
            a \[x] then ⋯
            \(1) see ⋯
        "}
    );
}

#[gpui::test]
async fn test_bracket_math_delimiters_do_not_style_intervening_prose(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let syntax = Arc::new(theme::SyntaxTheme::new_test([
        ("emphasis", gpui::Hsla::blue()),
        ("strikethrough", gpui::yellow()),
        ("link_text", gpui::Hsla::green()),
        ("link_uri", gpui::Hsla::red()),
    ]));
    cx.language_registry()
        .language_for_name(MARKDOWN_INLINE)
        .await
        .expect("registered Markdown inline grammar")
        .set_theme(&syntax);
    cx.set_state(indoc::indoc! {r"
        \(\eta_i=\sum_j J^{\rm res}_{ij}z_j\) has variance \(\sum_j(J^{\rm res}_{ij})^2\),

        Suppose that once it reaches some overlap \(m_*\), the network can complete the drawing reliably. Then
        \[
        \Pr(\text{reaches }m_*)\approx
        \Pr\!\left(R>m_*e^{-\Gamma_{\rm GN}}\right).
        \]

        *the value \(x_i\) is small*

        \(a**b\) [details](destˇination) \(c**d\)

        \(a~b\) text \(c~d\)

        ~~deleted text~~

        **\(a~b\) stays bold \(c~d\)**

        ## \(a~b\) stays a heading \(c~d\)
    "});
    cx.executor().run_until_parked();
    let preview = cx.display_text();
    assert!(preview.contains("⋯ has variance ⋯,"));
    assert!(preview.contains("⋯ text ⋯"));
    assert!(preview.contains("⋯, the network can complete the drawing reliably. Then"));
    assert_eq!(applied_block_count(&mut cx), 1);
    cx.update(|_, cx| {
        assert!(cx.global::<MathCache>().entries.iter().any(|(key, entry)| {
            key.style == MathStyle::Display && matches!(entry, MathEntry::Ready { .. })
        }));
    });

    let styled_text = |cx: &mut EditorTestContext, matches: fn(HighlightStyle) -> bool| {
        cx.update_editor(|editor, window, cx| {
            let snapshot = editor.snapshot(window, cx);
            let style = editor::EditorStyle {
                syntax: syntax.clone(),
                ..Default::default()
            };
            snapshot
                .display_snapshot
                .highlighted_chunks(
                    editor::display_map::DisplayRow(0)
                        ..snapshot.display_snapshot.max_point().row() + 1,
                    language::LanguageAwareStyling {
                        tree_sitter: true,
                        diagnostics: false,
                    },
                    &style,
                )
                .filter(|chunk| chunk.style.is_some_and(matches))
                .map(|chunk| chunk.text)
                .collect::<String>()
        })
    };
    let source_emphasis = |style: HighlightStyle| style.color == Some(gpui::Hsla::blue());
    let blue = styled_text(&mut cx, source_emphasis);
    assert!(blue.is_empty(), "unexpected source emphasis on {blue:?}");
    let source_strike = |style: HighlightStyle| style.color == Some(gpui::yellow());
    assert!(!styled_text(&mut cx, source_strike).contains(" text "));
    let struck = styled_text(&mut cx, |style| style.strikethrough.is_some());
    assert_eq!(struck, "deleted text");
    let bold = styled_text(&mut cx, |style| style.font_weight == Some(FontWeight::BOLD));
    assert!(bold.contains(" stays bold "));
    let heading = styled_text(&mut cx, |style| {
        style.font_weight == Some(FontWeight::SEMIBOLD)
    });
    assert!(heading.contains(" stays a heading "));
    let italic = styled_text(&mut cx, |style| {
        style.font_style == Some(gpui::FontStyle::Italic)
    });
    assert!(italic.contains("the value ") && italic.contains(" is small"));
    let link_uri = styled_text(&mut cx, |style| style.color == Some(gpui::Hsla::red()));
    assert!(
        link_uri.contains("destination"),
        "revealed link URI: {link_uri:?}"
    );

    cx.update_editor(|editor, _, cx| {
        editor
            .addon_mut::<LivePreviewAddon>()
            .expect("live preview")
            .enabled_override = Some(false);
        recompute(editor, cx);
    });
    cx.executor().run_until_parked();
    let source = styled_text(&mut cx, source_emphasis);
    assert!(source.contains("has variance"));
    assert!(source.contains("the network can complete the drawing reliably. Then"));
    assert!(styled_text(&mut cx, source_strike).contains(" text "));
}

#[gpui::test]
async fn test_bracket_math_hides_no_markdown_inside(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // The grammar parses a `\(...\)` formula as prose, finding emphasis and a
    // link in it. Revealed for editing, the LaTeX must read exactly as typed.
    cx.set_state(indoc::indoc! {r"
        plain line
        see \(ˇ a*b*c + [x](y) \) here
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {r"
            plain line
            see \( a*b*c + [x](y) \) here
        "}
    );

    // Emphasis the grammar pairs across the formula's edge is not emphasis.
    cx.set_state(indoc::indoc! {r"
        ˇplain line
        see \( a*b \) and c* here
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            see ⋯ and c* here
        "}
    );
}

#[gpui::test]
async fn test_bracket_display_math_renders_as_block(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {r"
        ˇplain line

        \[
        \int_0^\infty e^{-x^2} dx = \frac{\sqrt{\pi}}{2}
        \]
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    assert!(
        !cx.display_text().contains("frac"),
        "display math should be replaced by its widget: {}",
        cx.display_text()
    );

    cx.set_state(indoc::indoc! {r"
        ˇplain line

        \[ a = b \]
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // A `\\[2pt]` line break inside the formula is not a delimiter.
    cx.set_state(indoc::indoc! {r"
        ˇplain line

        \[
        a \\[2pt] b
        \]
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
}

#[gpui::test]
async fn test_bracket_display_math_with_setext_underlines(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {r"
        ˇBefore
        \[
        a+b
        \]
        Between
        \[
        x
        =
        y
        =
        z
        -
        w
        \]
        After

        Title
        =

        \[
        u
        =
        v
        -

        separated
        \]
    "});
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, cx| {
        let markers = extract_markers(editor, cx).expect("markdown markers");
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let blocks: Vec<_> = markers
            .blocks
            .iter()
            .map(|block| {
                let start = block.range.start.to_point(&snapshot).row;
                let end = block.range.end.to_point(&snapshot).row;
                let formula = match &block.kind {
                    BlockRenderKind::Math { source } => Some(source.trim()),
                    BlockRenderKind::Markdown => None,
                    _ => panic!("unexpected block"),
                };
                (start, end, formula)
            })
            .collect();
        assert_eq!(
            blocks,
            [
                (1, 3, Some("a+b")),
                (5, 13, Some("x\n=\ny\n=\nz\n-\nw")),
                (16, 17, None),
                (19, 21, None),
                (22, 23, None),
            ]
        );
    });
}

#[gpui::test]
async fn test_escaped_brackets_and_parentheses_stay_text(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // Mid-line `\[...\]` is how Pandoc and Notion escape brackets, so only
    // `\[...\]` alone on its lines is display math. An escaped backslash
    // does not open a formula, and math never spans paragraphs.
    cx.set_state(indoc::indoc! {r"
        ˇplain line
        see \[1\] and \[citation needed\]
        a \\(x\\) b
        open \( here

        closed \) there
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {r"
            plain line
            see \[1\] and \[citation needed\]
            a \\(x\\) b
            open \( here

            closed \) there
        "}
    );

    // A link destination escapes its URL's parentheses the same way.
    cx.set_state(indoc::indoc! {r"
        plain line
        see [Foo](https://example.com/Foo_\(bˇar\)) here
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {r"
            plain line
            see [Foo](https://example.com/Foo_\(bar\)) here
        "}
    );

    // Code spans keep their delimiters as code.
    cx.set_state(indoc::indoc! {r"
        plain line
        write `\(xˇ\)` for math
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {r"
            plain line
            write `\(x\)` for math
        "}
    );
}

#[gpui::test]
async fn test_editing_a_table_cell_keeps_its_layout(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let words = "goodbye ".repeat(40);
    let words = words.trim();
    cx.set_state(&format!(
        "ˇplain line\n\n| Left | Right | Center |\n| --- | ---: | :---: |\n\
         | {words} | {words} | {words} |\n| a | b | c |\n"
    ));
    cx.executor().run_until_parked();

    for column in 0..3 {
        let selector: &'static str = ["mdlp-cell-0-0", "mdlp-cell-0-1", "mdlp-cell-0-2"][column];
        let rendered = cx.cx.debug_bounds(selector).expect("cell rendered");
        let line_height = cx.update_editor(|editor, window, cx| {
            editor
                .style(cx)
                .text
                .line_height_in_pixels(window.rem_size())
        });
        assert!(
            rendered.size.height > line_height * 3.,
            "the cell must wrap for this test to mean anything: {rendered:?}"
        );

        // On the second of the cell's lines, near its middle.
        let press = gpui::point(
            rendered.center().x,
            rendered.top() + gpui::px(4.) + line_height * 1.5,
        );
        cx.cx
            .simulate_mouse_down(press, gpui::MouseButton::Left, Modifiers::none());
        cx.cx
            .simulate_mouse_up(press, gpui::MouseButton::Left, Modifiers::none());
        cx.executor().run_until_parked();

        let editing = cx.cx.debug_bounds(selector).expect("cell still drawn");
        assert_eq!(rendered, editing, "opening {selector} must not resize it");

        let cell_editor = active_cell_editor(&mut cx);
        let text_and_cursor = |cx: &mut EditorTestContext| {
            cx.update(|_, cx| {
                cell_editor.update(cx, |editor, cx| {
                    let display = editor.display_snapshot(cx);
                    let cursor = editor
                        .selections
                        .newest::<MultiBufferOffset>(&display)
                        .head();
                    (editor.text(cx), cursor.0)
                })
            })
        };
        let (text, cursor) = text_and_cursor(&mut cx);
        assert_eq!(text, words);

        // The open editor resolves the same press by its own layout, so it
        // agrees only if the text did not move under the pointer. It rounds to
        // the nearer side of a character, where rendered text takes the left.
        cx.cx
            .simulate_mouse_down(press, gpui::MouseButton::Left, Modifiers::none());
        cx.cx
            .simulate_mouse_up(press, gpui::MouseButton::Left, Modifiers::none());
        cx.executor().run_until_parked();
        assert_eq!(active_cell_editor(&mut cx), cell_editor);
        let (_, cursor_in_editor) = text_and_cursor(&mut cx);
        assert!(
            cursor > 0 && cursor < words.len() && cursor.abs_diff(cursor_in_editor) <= 1,
            "{selector}: opened at {cursor}, but the press is at {cursor_in_editor}"
        );

        cx.update_editor(|editor, _, cx| commit_active_cell(editor, cx));
        cx.executor().run_until_parked();
    }
    assert_eq!(cx.buffer_text().matches("goodbye").count(), 120);
}

fn active_cell_editor(cx: &mut EditorTestContext) -> Entity<Editor> {
    cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .and_then(|addon| addon.active_cell.as_ref())
            .expect("a cell is being edited")
            .editor
            .clone()
    })
}

/// A note with one 40-row table and enough text after it to scroll past it.
async fn long_table_context(cx: &mut TestAppContext) -> EditorTestContext {
    let mut cx = markdown_test_context(cx).await;
    let rows = (0..40)
        .map(|row| format!("| a{row} | b{row} |\n"))
        .collect::<String>();
    let trailing = "more text\n\n".repeat(100);
    cx.set_state(&format!(
        "ˇplain line\n\n| Left | Right |\n| --- | --- |\n{rows}\n{trailing}"
    ));
    cx.executor().run_until_parked();
    cx
}

fn scroll_to_y(cx: &mut EditorTestContext, y: f64) {
    cx.update_editor(|editor, window, cx| {
        editor.set_scroll_position(gpui::point(0., y), window, cx);
        cx.notify();
    });
    cx.executor().run_until_parked();
}

fn cell_bounds(cx: &mut EditorTestContext, selector: &'static str) -> gpui::Bounds<Pixels> {
    cx.cx.debug_bounds(selector).expect("cell rendered")
}

/// Jumps to an occurrence of `query` the way the search bar does.
fn search_to(cx: &mut EditorTestContext, query: &str, occurrence: usize) {
    cx.update_editor(|editor, window, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let matches = snapshot
            .text()
            .match_indices(query)
            .map(|(start, found)| {
                snapshot.anchor_after(MultiBufferOffset(start))
                    ..snapshot.anchor_before(MultiBufferOffset(start + found.len()))
            })
            .collect::<Vec<_>>();
        let token = SearchToken::default();
        editor.update_matches(&matches, Some(occurrence), token, window, cx);
        editor.activate_match(occurrence, &matches, token, window, cx);
    });
    cx.executor().run_until_parked();
}

fn cursor_is_on_screen(cx: &mut EditorTestContext) -> bool {
    cx.update_editor(|editor, window, cx| {
        let snapshot = editor.snapshot(window, cx);
        let head = editor
            .selections
            .newest_display(&snapshot.display_snapshot)
            .head();
        let top = editor.scroll_position(cx).y;
        let visible = editor.visible_line_count().expect("editor drawn");
        let row = f64::from(head.row().0);
        row >= top && row + 1. <= top + visible
    })
}

#[gpui::test]
async fn test_search_shows_the_source_of_the_table_a_match_is_in(cx: &mut TestAppContext) {
    let mut cx = long_table_context(cx).await;
    let shown =
        |cx: &mut EditorTestContext| cx.update_editor(|editor, _, cx| editor.display_text(cx));
    assert!(!shown(&mut cx).contains("| a20 |"));

    // Every step stays in one table, which each jump would remove again.
    for start in [0., 20., 60.] {
        for cell in ["b2 ", "b20 ", "b39 "] {
            scroll_to_y(&mut cx, start);
            search_to(&mut cx, cell, 0);
            assert!(shown(&mut cx).contains("| a20 | b20 |"), "{cell}");
            assert!(cursor_is_on_screen(&mut cx), "{cell} from {start}");
        }
    }

    search_to(&mut cx, "more text", 0);
    assert!(!shown(&mut cx).contains("| a20 |"), "the table is back");
    cx.update_editor(|editor, _, cx| {
        let blocks = editor
            .addon::<LivePreviewAddon>()
            .expect("live preview is attached")
            .applied_blocks
            .iter()
            .map(|block| block.block_id)
            .collect::<Vec<_>>();
        assert!(!blocks.is_empty());
        for block in blocks {
            assert!(editor.row_for_block(block, cx).is_some());
        }
    });
}

#[gpui::test]
async fn test_search_shows_source_only_where_the_current_match_is(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let text = "---\ntopic: mango\n---\n\nplain\n\n| a | b |\n| --- | --- |\n| fig | 2 |\n\n\
                ![kiwi](missing.png)\n\n| c | d |\n| --- | --- |\n| plum | 4 |\n\nend\n";
    cx.set_state(&format!("{text}ˇ"));
    cx.executor().run_until_parked();

    let sources = ["topic: mango", "| fig |", "![kiwi]", "| plum |"];
    for (query, expected) in [
        ("mango", Some(0)),
        ("fig", Some(1)),
        ("plum", Some(3)),
        ("kiwi", Some(2)),
        ("plain", None),
    ] {
        search_to(&mut cx, query, 0);
        let shown = cx.update_editor(|editor, _, cx| editor.display_text(cx));
        for (index, source) in sources.iter().enumerate() {
            assert_eq!(
                shown.contains(source),
                expected == Some(index),
                "{source:?} after searching {query:?} in {shown:?}"
            );
        }
    }

    // Only a search does this: an ordinary cursor leaves the table rendered.
    let fig = text.find("fig").expect("in the text");
    select_offsets(&mut cx, fig..fig);
    let shown = cx.update_editor(|editor, _, cx| editor.display_text(cx));
    assert!(!shown.contains("| fig |"), "{shown:?}");
}

#[gpui::test]
async fn test_closing_search_renders_the_block_again(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for (before, block, after) in BLOCKS_THAT_STAY_RENDERED {
        let text = format!("{before}{block}{after}");
        cx.set_state(&format!("{text}ˇ"));
        cx.executor().run_until_parked();

        // The second round reopens search on the match the cursor is still on.
        for _ in 0..2 {
            search_to(&mut cx, "fig", 0);
            assert_eq!(applied_block_count(&mut cx), 0, "{block:?}");
            cx.update_editor(|editor, window, cx| editor.clear_matches(window, cx));
            cx.executor().run_until_parked();
            assert_eq!(applied_block_count(&mut cx), 1, "{block:?}");
        }

        // Later redraws must not bring the source back.
        cx.update_editor(|editor, _, cx| apply_decorations(editor, cx));
        assert_eq!(applied_block_count(&mut cx), 1, "{block:?}");

        cx.simulate_input("X");
        cx.executor().run_until_parked();
        assert_eq!(cx.buffer_text(), text.replacen("fig", "X", 1));
    }
}

// A search removes the widget its match is in, and skipping the decorations
// afterwards left the raw source on screen (a regression from #263).
#[gpui::test]
async fn test_a_widget_the_editor_removed_is_put_back(cx: &mut TestAppContext) {
    let mut cx = long_table_context(cx).await;
    let text = cx.buffer_text();
    let cell = text.find("a20").expect("in the text");
    for offset in [cell, cell + 1] {
        cx.update_editor(|editor, _, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let range = snapshot.anchor_after(MultiBufferOffset(offset))
                ..snapshot.anchor_before(MultiBufferOffset(offset + 1));
            editor.unfold_ranges(&[range], false, false, cx);
        });
        select_offsets(&mut cx, offset..offset);
        let shown = cx.update_editor(|editor, _, cx| editor.display_text(cx));
        assert!(!shown.contains("| a20 |"), "{shown:?}");
    }
}

/// Shows a block's source the way its `</>` button does.
fn reveal_source_at(cx: &mut EditorTestContext, offset: usize) {
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let addon = editor
            .addon_mut::<LivePreviewAddon>()
            .expect("live preview is attached");
        let range = addon
            .applied_blocks
            .iter()
            .map(|block| block.range.clone())
            .find(|range| {
                range.start.to_offset(&snapshot).0 <= offset
                    && offset <= range.end.to_offset(&snapshot).0
            })
            .expect("a block is rendered here");
        addon.source_revealed = Some(range);
        apply_decorations(editor, cx);
    });
    cx.executor().run_until_parked();
}

const BLOCKS_THAT_STAY_RENDERED: [(&str, &str, &str); 3] = [
    (
        "plain\n\n",
        "| a | b |\n| --- | --- |\n| fig | 2 |\n| date | 3 |",
        "\n\nend\n",
    ),
    ("plain\n\n", "![fig](missing.png)", "\n\nend\n"),
    ("", "---\ntopic: fig\n---", "\n\nend\n"),
];

// The editor resolves a selection inside a widget to all of the widget's
// source, so typing one letter on a table replaced the table with it.
#[gpui::test]
async fn test_editing_inside_a_rendered_block_edits_only_there(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    type Edit = (&'static str, fn(&mut EditorTestContext));
    let edits: [Edit; 8] = [
        ("type", |cx| cx.simulate_input("X")),
        ("newline", |cx| cx.dispatch_action(editor::actions::Newline)),
        ("paste", |cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
            cx.dispatch_action(editor::actions::Paste)
        }),
        ("backspace", |cx| {
            cx.dispatch_action(editor::actions::Backspace)
        }),
        ("delete", |cx| cx.dispatch_action(editor::actions::Delete)),
        ("delete word", |cx| {
            cx.dispatch_action(editor::actions::DeleteToPreviousWordStart {
                ignore_newlines: false,
                ignore_brackets: false,
            })
        }),
        ("delete to line start", |cx| {
            cx.dispatch_action(editor::actions::DeleteToBeginningOfLine::default())
        }),
        ("tab", |cx| cx.dispatch_action(editor::actions::Tab)),
    ];
    for (before, block, after) in BLOCKS_THAT_STAY_RENDERED {
        let text = format!("{before}{block}{after}");
        let word = text.find("fig").expect("in the text");
        let (start, end) = (before.len(), before.len() + block.len());
        for selection in [start..start, word..word, word..word + 3, end..end] {
            for (name, edit) in &edits {
                let results = [true, false].map(|revealed_first| {
                    cx.set_state(&format!("{text}ˇ"));
                    cx.executor().run_until_parked();
                    // Replacing the text stretches the block the last round revealed.
                    cx.update_editor(|editor, _, _| {
                        if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                            addon.source_revealed = None;
                        }
                    });
                    select_offsets(&mut cx, selection.clone());
                    assert_eq!(applied_block_count(&mut cx), 1, "{block:?}");
                    if revealed_first {
                        reveal_source_at(&mut cx, selection.start);
                    }
                    edit(&mut cx);
                    cx.executor().run_until_parked();
                    cx.buffer_text()
                });
                // Only deleting backward from the top of the file has nothing to do.
                if selection.start > 0 {
                    assert_ne!(results[0], text, "{name} at {selection:?} in {block:?}");
                }
                assert_eq!(
                    results[1], results[0],
                    "{name} at {selection:?} in {block:?}"
                );
            }
        }
    }
}

#[gpui::test]
async fn test_typing_on_a_block_reached_with_the_arrow_keys(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for (before, block, after) in &BLOCKS_THAT_STAY_RENDERED[..2] {
        cx.set_state(&format!("plain\nˇ\n{block}{after}"));
        cx.executor().run_until_parked();
        cx.dispatch_action(zed_actions::editor::MoveDown);
        cx.executor().run_until_parked();
        assert_eq!(applied_block_count(&mut cx), 1, "moving leaves it rendered");

        cx.simulate_input("XY");
        cx.executor().run_until_parked();
        assert_eq!(cx.buffer_text(), format!("{before}XY{block}{after}"));
        let shown = cx.update_editor(|editor, _, cx| editor.display_text(cx));
        assert!(shown.contains("fig"), "the edit is visible: {shown:?}");
    }
}

#[gpui::test]
async fn test_typing_in_a_table_shows_its_source_until_the_cursor_leaves(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let text = "| a |\n| --- |\n| fig |\n\n| b |\n| --- |\n| fig |\n\nend\n";
    cx.set_state(&format!("{text}ˇ"));
    cx.executor().run_until_parked();
    let cells = text
        .match_indices("fig")
        .map(|(start, _)| MultiBufferOffset(start)..MultiBufferOffset(start))
        .collect::<Vec<_>>();
    cx.update_editor(|editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges(cells)
        });
    });
    cx.simulate_input("a");
    cx.simulate_input("b");
    cx.executor().run_until_parked();
    let edited = text.replace("fig", "abfig");
    assert_eq!(
        cx.buffer_text(),
        edited,
        "each cursor types in its own table"
    );

    select_offsets(&mut cx, 8..8);
    cx.simulate_input(" ");
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1, "its source stays shown");
    let end = cx.buffer_text().len();
    select_offsets(&mut cx, end..end);
    assert_eq!(applied_block_count(&mut cx), 2);

    cx.update_editor(|editor, window, cx| {
        editor.undo(&Default::default(), window, cx);
        editor.undo(&Default::default(), window, cx);
        editor.undo(&Default::default(), window, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), text);
}

#[gpui::test]
async fn test_cutting_in_a_rendered_table(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let text = "plain\n\n| a |\n| --- |\n| fig |\n\nend\n";
    let word = text.find("fig").expect("in the text");
    let mut cut = |range: Range<usize>, action: Box<dyn gpui::Action>| {
        cx.set_state(&format!("{text}ˇ"));
        cx.executor().run_until_parked();
        select_offsets(&mut cx, range);
        cx.update_editor(|_, window, cx| window.dispatch_action(action, cx));
        cx.executor().run_until_parked();
        cx.buffer_text()
    };
    assert_eq!(
        cut(word..word + 3, Box::new(editor::actions::Cut)),
        text.replace("fig", "")
    );
    assert_eq!(
        cut(word..word, Box::new(editor::actions::KillRingCut)),
        text.replace("fig |", "")
    );
    // Nothing selected cuts the line, and a rendered table is one line.
    assert_eq!(
        cut(word..word, Box::new(editor::actions::Cut)),
        "plain\n\n\n\nend\n"
    );
}

#[gpui::test]
async fn test_edit_keys_leave_a_read_only_table_rendered(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let text = "| a |\n| --- |\n| fig |\n\nend\n";
    cx.set_state(&format!("{text}ˇ"));
    cx.executor().run_until_parked();
    let word = text.find("fig").expect("in the text");
    select_offsets(&mut cx, word..word + 3);
    cx.update_editor(|editor, _, _| editor.set_read_only(true));
    cx.simulate_input("X");
    cx.dispatch_action(editor::actions::Backspace);
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), text);
    assert_eq!(applied_block_count(&mut cx), 1);
}

#[gpui::test]
async fn test_composing_text_in_a_rendered_table(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;

    let mut cx = markdown_test_context(cx).await;
    let text = "| a |\n| --- |\n| fig |\n\nend\n";
    cx.set_state(&format!("{text}ˇ"));
    cx.executor().run_until_parked();
    let word = text.find("fig").expect("in the text");
    select_offsets(&mut cx, word..word);
    for composed in ["n", "ni"] {
        cx.update_editor(|editor, window, cx| {
            editor.replace_and_mark_text_in_range(None, composed, None, window, cx)
        });
        cx.executor().run_until_parked();
        assert_eq!(
            cx.buffer_text(),
            text.replace("fig", &format!("{composed}fig"))
        );
    }
    cx.update_editor(|editor, window, cx| editor.replace_text_in_range(None, "你", window, cx));
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), text.replace("fig", "你fig"));
}

fn editor_top(cx: &mut EditorTestContext) -> Pixels {
    cx.update_editor(|editor, _, _| editor.last_bounds().expect("editor drawn").top())
}

/// A row that the pinned header covers at least partly, and that row's cell.
fn covered_cell(cx: &mut EditorTestContext) -> (usize, gpui::Bounds<Pixels>) {
    let header = cell_bounds(cx, "mdlp-cell-h-0");
    (0..40)
        .map(|row| (row, cell_bounds(cx, format!("mdlp-cell-{row}-0").leak())))
        .find(|(_, cell)| cell.bottom() > header.top() + px(1.))
        .expect("a row is under the header")
}

#[gpui::test]
async fn test_table_header_stays_visible_while_its_table_scrolls(cx: &mut TestAppContext) {
    let mut cx = long_table_context(cx).await;
    let top = editor_top(&mut cx);
    let natural = cell_bounds(&mut cx, "mdlp-cell-h-0");
    let first_row = cell_bounds(&mut cx, "mdlp-cell-0-0");
    assert!(natural.top() > top, "the header starts in its own place");
    assert_eq!(natural.bottom(), first_row.top());

    scroll_to_y(&mut cx, 20.);
    let pinned = cell_bounds(&mut cx, "mdlp-cell-h-0");
    assert!(cell_bounds(&mut cx, "mdlp-cell-0-0").bottom() < top);
    assert_eq!(pinned.top(), top);
    assert_eq!(pinned.size, natural.size);
    assert_eq!(pinned.left(), natural.left());

    // Near the table's end the header leaves with the last row.
    let last_row = cell_bounds(&mut cx, "mdlp-cell-39-0");
    let line_height = cx.update_editor(|editor, window, cx| {
        editor
            .style(cx)
            .text
            .line_height_in_pixels(window.rem_size())
    });
    let to_table_end = f64::from((last_row.bottom() - top) / line_height);
    scroll_to_y(&mut cx, 20. + to_table_end - 0.5);
    let leaving = cell_bounds(&mut cx, "mdlp-cell-h-0");
    assert_eq!(
        leaving.bottom(),
        cell_bounds(&mut cx, "mdlp-cell-39-0").bottom()
    );
    assert!(leaving.top() < top);

    scroll_to_y(&mut cx, 0.);
    assert_eq!(cell_bounds(&mut cx, "mdlp-cell-h-0"), natural);
}

#[gpui::test]
async fn test_pinned_table_header_takes_presses_from_the_row_under_it(cx: &mut TestAppContext) {
    let mut cx = long_table_context(cx).await;
    scroll_to_y(&mut cx, 20.);
    let header = cell_bounds(&mut cx, "mdlp-cell-h-0");
    let (_, covered) = covered_cell(&mut cx);
    let press = gpui::point(header.center().x, header.top().max(covered.top()) + px(3.));
    assert!(header.contains(&press) && covered.contains(&press));

    cx.cx
        .simulate_mouse_down(press, gpui::MouseButton::Left, Modifiers::none());
    cx.cx
        .simulate_mouse_up(press, gpui::MouseButton::Left, Modifiers::none());
    cx.executor().run_until_parked();

    let cell_editor = active_cell_editor(&mut cx);
    let text = cx.update(|_, cx| cell_editor.read(cx).text(cx));
    assert_eq!(text, "Left");
    assert_eq!(
        cell_bounds(&mut cx, "mdlp-cell-h-0").top(),
        header.top(),
        "the header stays pinned while it is edited"
    );
}

#[gpui::test]
async fn test_row_dropped_on_the_pinned_table_header_becomes_the_first(cx: &mut TestAppContext) {
    let mut cx = long_table_context(cx).await;
    scroll_to_y(&mut cx, 20.);
    let header = cell_bounds(&mut cx, "mdlp-cell-h-0");
    let (covered_row, _) = covered_cell(&mut cx);
    let dragged_row = covered_row + 4;
    let handle = cell_bounds(&mut cx, format!("mdlp-row-handle-{dragged_row}").leak()).center();

    cx.cx
        .simulate_mouse_down(handle, gpui::MouseButton::Left, Modifiers::none());
    for position in [handle + gpui::point(px(5.), px(-5.)), header.center()] {
        cx.cx
            .simulate_mouse_move(position, gpui::MouseButton::Left, Modifiers::none());
        cx.executor().run_until_parked();
    }
    cx.cx
        .simulate_mouse_up(header.center(), gpui::MouseButton::Left, Modifiers::none());
    cx.executor().run_until_parked();

    let text = cx.update_editor(|editor, _, cx| editor.text(cx));
    assert_eq!(
        text.lines().nth(4),
        Some(format!("| a{dragged_row} | b{dragged_row} |").as_str())
    );
}

#[gpui::test]
async fn test_table_header_unpins_rather_than_cover_the_edited_row(cx: &mut TestAppContext) {
    let mut cx = long_table_context(cx).await;
    scroll_to_y(&mut cx, 20.);
    let top = editor_top(&mut cx);
    let header = cell_bounds(&mut cx, "mdlp-cell-h-0");
    let (covered_row, _) = covered_cell(&mut cx);

    let below: &'static str = format!("mdlp-cell-{}-0", covered_row + 4).leak();
    let press = cell_bounds(&mut cx, below).center();
    cx.cx
        .simulate_mouse_down(press, gpui::MouseButton::Left, Modifiers::none());
    cx.cx
        .simulate_mouse_up(press, gpui::MouseButton::Left, Modifiers::none());
    cx.executor().run_until_parked();
    active_cell_editor(&mut cx);
    assert_eq!(cell_bounds(&mut cx, "mdlp-cell-h-0"), header);

    // Scroll the edited row up to where the header was.
    let line_height = cx.update_editor(|editor, window, cx| {
        editor
            .style(cx)
            .text
            .line_height_in_pixels(window.rem_size())
    });
    let distance = f64::from((cell_bounds(&mut cx, below).top() - top) / line_height);
    scroll_to_y(&mut cx, 20. + distance);
    assert!(
        cell_bounds(&mut cx, "mdlp-cell-h-0").bottom() <= top,
        "the header is back in its own place, above the viewport"
    );
}

// Pins a borrowed behavior: the editor masks blocks behind its sticky scroll
// lines while painting, which is how the table header learns to sit below them.
#[gpui::test]
async fn test_table_header_pins_below_sticky_scroll_lines(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update(|_, cx| {
        cx.update_global::<settings::SettingsStore, _>(|store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.editor.sticky_scroll = Some(settings::StickyScrollContent {
                    enabled: Some(true),
                });
            });
        });
    });
    let rows = "| a | b |\n".repeat(40);
    let trailing = "more text\n\n".repeat(100);
    cx.set_state(&format!(
        "ˇ# Heading\n\n| Left | Right |\n| --- | --- |\n{rows}\n{trailing}"
    ));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.executor().run_until_parked();

    scroll_to_y(&mut cx, 20.);
    // The header learns how much is covered from the frame before.
    cx.update_editor(|_, _, cx| cx.notify());
    cx.executor().run_until_parked();
    let line_height = cx.update_editor(|editor, window, cx| {
        editor
            .style(cx)
            .text
            .line_height_in_pixels(window.rem_size())
    });
    let top = editor_top(&mut cx);
    assert_eq!(
        cell_bounds(&mut cx, "mdlp-cell-h-0").top(),
        top + line_height
    );
}

#[test]
fn test_pinned_header_shift() {
    let bounds = |top: f32, height: f32| {
        gpui::Bounds::new(
            gpui::point(px(0.), px(top)),
            gpui::size(px(100.), px(height)),
        )
    };
    let shift = |header_top: f32, header_height: f32, edited| {
        pinned_header_shift(
            bounds(header_top, header_height),
            px(header_top + 1000.),
            px(50.),
            px(400.),
            edited,
        )
    };
    assert_eq!(shift(80., 30., None), px(0.), "still below the top");
    assert_eq!(shift(-100., 30., None), px(150.));
    assert_eq!(shift(-940., 30., None), px(970.), "stops at the last row");
    assert_eq!(shift(-100., 201., None), px(0.), "too tall for the pane");
    assert_eq!(shift(-100., 30., Some(bounds(60., 30.))), px(0.));
    assert_eq!(shift(-100., 30., Some(bounds(80., 30.))), px(150.));
}

#[gpui::test]
async fn test_table_cell_grows_while_it_is_edited(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇplain line\n\n| Field | Note |\n| --- | --- |\n| a | b |\n");
    cx.executor().run_until_parked();
    let before = cx.cx.debug_bounds("mdlp-cell-0-1").expect("cell rendered");
    cx.cx
        .simulate_mouse_down(before.center(), gpui::MouseButton::Left, Modifiers::none());
    cx.cx
        .simulate_mouse_up(before.center(), gpui::MouseButton::Left, Modifiers::none());
    cx.executor().run_until_parked();

    cx.cx.simulate_input(" and many more words than fit");
    cx.executor().run_until_parked();
    let after = cx.cx.debug_bounds("mdlp-cell-0-1").expect("cell drawn");
    assert_eq!(after.size.width, before.size.width);
    assert!(
        after.size.height > before.size.height * 1.5,
        "typing past the column must grow the row, got {before:?} then {after:?}"
    );

    cx.cx.dispatch_action(editor::actions::Newline);
    cx.executor().run_until_parked();
    assert!(
        cx.buffer_text()
            .contains("| b and many more words than fit |"),
        "Enter must commit the cell: {}",
        cx.buffer_text()
    );
}

#[test]
fn test_cell_press_offsets_map_to_the_source() {
    let source = r"see [[Method\|the method]] then $x^2$ and [[B]] end";
    let (text, rewrites) = rewrite_wikilinks_as_links(source);
    let mapped = |needle: &str| {
        let segment_offset = split_cell_math(&text)
            .into_iter()
            .find_map(|segment| match segment {
                CellSegment::Text { text, start, .. } => {
                    text.find(needle).map(|offset| start + offset)
                }
                CellSegment::Math { .. } => None,
            })
            .expect("the needle is in a text run");
        offset_before_rewrites(&rewrites, segment_offset)
    };
    for needle in ["see", "then", "and", "end"] {
        assert_eq!(Some(mapped(needle)), source.find(needle), "{needle}");
    }
    assert_eq!(
        Some(mapped("method](")),
        source.find(" then"),
        "a press inside a wikilink lands after it"
    );

    let formula_end = split_cell_math(&text)
        .into_iter()
        .find_map(|segment| match segment {
            CellSegment::Math { end, .. } => Some(end),
            CellSegment::Text { .. } => None,
        })
        .expect("a formula");
    assert_eq!(
        Some(offset_before_rewrites(&rewrites, formula_end)),
        source.find(" and")
    );
}

#[gpui::test]
async fn test_table_cell_br_breaks_the_line(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | Degree | Year |
        | --- | --- |
        | **Ph.D.**<br>University of Arizona | 2006 |
        | **B.S.** | 2001 |
    "});
    cx.executor().run_until_parked();

    let broken = cx
        .cx
        .debug_bounds("mdlp-cell-0-0")
        .expect("cell with <br> rendered");
    let single_line = cx
        .cx
        .debug_bounds("mdlp-cell-1-0")
        .expect("single-line cell rendered");

    assert!(
        broken.size.height > single_line.size.height,
        "<br> must render as a line break rather than literal text, got broken={:?} single={:?}",
        broken.size,
        single_line.size
    );
}

#[gpui::test]
async fn test_table_cells_fill_their_row(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | Stone | Provenance |
        | --- | --- |
        | Duan | Lower rock, purple-brown with banded eyes<br>Zhaoqing, Guangdong, quarried 1782 |
    "});
    cx.executor().run_until_parked();

    let short = cx
        .cx
        .debug_bounds("mdlp-cell-0-0")
        .expect("short cell rendered");
    let tall = cx
        .cx
        .debug_bounds("mdlp-cell-0-1")
        .expect("tall cell rendered");

    // A short cell must stretch to its row rather than sit centered at its own
    // content height, which would leave the grid lines ragged.
    assert_eq!(
        short.size.height, tall.size.height,
        "cells in one row must share a height, got short={:?} tall={:?}",
        short.size, tall.size
    );
}

#[test]
fn test_wikilink_display_text_in_cells() {
    // The display text `wikilink_link_text` labels each link with.
    let wikilink_display_text = |text| replace_wikilinks(text, |_, display| display.to_string()).0;
    // Matches what `scan_wikilinks` conceals to outside a table.
    assert_eq!(wikilink_display_text("[[reading-list]]"), "reading-list");
    assert_eq!(wikilink_display_text("[[note|alias]]"), "alias");
    assert_eq!(wikilink_display_text("[[Note#heading]]"), "Note#heading");
    // Inside a pipe table the alias separator must be escaped or it splits the
    // cell, so this is the form that actually reaches a cell renderer.
    assert_eq!(wikilink_display_text(r"[[note\|alias]]"), "alias");
    assert_eq!(
        wikilink_display_text("see [[duan-ratios]] and [[a|b]] here"),
        "see duan-ratios and b here"
    );

    // Left raw, same as the concealment path.
    assert_eq!(wikilink_display_text("![[embed.png]]"), "![[embed.png]]");
    assert_eq!(wikilink_display_text("`[[literal]]`"), "`[[literal]]`");
    assert_eq!(wikilink_display_text("``a `[[x]]` b``"), "``a `[[x]]` b``");
    assert_eq!(wikilink_display_text("[[]]"), "[[]]");
    assert_eq!(wikilink_display_text("[[unclosed"), "[[unclosed");

    // Untouched text is borrowed rather than rebuilt.
    assert!(matches!(
        wikilink_display_text("no links here"),
        std::borrow::Cow::Borrowed(_)
    ));

    // A code span must not shield a wikilink that sits outside it.
    assert_eq!(
        wikilink_display_text("`code` then [[note]]"),
        "`code` then note"
    );
}

#[gpui::test]
async fn test_highlight_marks_conceal(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        a ==marked phrase== here
        code stays raw: `==nope==`
        loose delimiters: a == b == c
        empty stays raw: ====
    "});
    cx.executor().run_until_parked();
    let display = cx.display_text();
    assert!(display.contains("a marked phrase here"), "{display}");
    assert!(display.contains("code stays raw: ==nope=="), "{display}");
    assert!(
        display.contains("loose delimiters: a == b == c"),
        "{display}"
    );
    assert!(display.contains("empty stays raw: ===="), "{display}");

    // Only the one real mark carries the highlight.
    let highlighted = cx.update_editor(|editor, _, cx| {
        editor
            .text_highlights(HighlightKey::MarkdownLivePreview(HIGHLIGHT), cx)
            .map_or(0, |(_, ranges)| ranges.len())
    });
    assert_eq!(highlighted, 1);

    // Touching the mark hands back its source, like every inline construct.
    cx.set_state(indoc::indoc! {"
        plain line
        a ==markeˇd phrase== here
    "});
    cx.executor().run_until_parked();
    assert!(
        cx.display_text().contains("a ==marked phrase== here"),
        "{}",
        cx.display_text()
    );
}

/// Obsidian colors a highlight by the emoji it opens with, and hides the emoji.
#[gpui::test]
async fn test_highlight_emoji_picks_the_color(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        ==🔴red== ==🟠orange== ==🟢green== ==🔵blue== ==🟣purple==
        ==🟥red2== ==🟧orange2== ==🟩green2== ==🟦blue2== ==🟪purple2==
        ==plain== ==🟡yellow== ==🟨yellow2== ==🟤brown== ==late 🔵== ==🔵==
        ==🟢 spaced== `==🔵code==`
    "});
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(
        cx.display_text(),
        indoc::indoc! {"
            plain line
            red orange green blue purple
            red2 orange2 green2 blue2 purple2
            plain yellow yellow2 🟤brown late 🔵 🔵
            spaced ==🔵code==
        "}
    );

    let mut highlighted = |key: usize| {
        cx.update_editor(|editor, _, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            editor
                .text_highlights(HighlightKey::MarkdownLivePreview(key), cx)
                .map(|(_, ranges)| {
                    ranges
                        .iter()
                        .map(|range| snapshot.text_for_range(range.clone()).collect::<String>())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    };
    for (color, expected) in [
        vec!["red", "red2"],
        vec!["orange", "orange2"],
        vec!["green", "green2", "spaced"],
        vec!["blue", "blue2"],
        vec!["purple", "purple2"],
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(highlighted(COLORED_HIGHLIGHT_BASE + color), expected);
    }
    assert_eq!(
        highlighted(HIGHLIGHT),
        ["plain", "yellow", "yellow2", "🟤brown", "late 🔵", "🔵"]
    );

    // The emoji comes back with the rest of the source, so it can be changed.
    cx.set_state("a ==🔵blˇue== mark\n");
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(cx.display_text(), "a ==🔵blue== mark\n");

    // A mark that loses its color must not leave the old one behind.
    cx.set_state("ˇa ==blue== mark\n");
    cx.executor().run_until_parked();
    assert!(cx.update_editor(|editor, _, cx| {
        (0..HIGHLIGHT_COLORS.len()).all(|color| {
            let key = HighlightKey::MarkdownLivePreview(COLORED_HIGHLIGHT_BASE + color);
            editor
                .text_highlights(key, cx)
                .is_none_or(|(_, ranges)| ranges.is_empty())
        })
    }));
}

#[gpui::test]
async fn test_tags_are_styled_without_concealment(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        filed under #research and #area/methods today
        not a tag: example.com/#top or [[Note#section]] or #1
        code stays raw: `#nope`
    "});
    cx.executor().run_until_parked();

    // A tag keeps its `#`: it is styled in place, never concealed.
    let display = cx.display_text();
    assert!(
        display.contains("filed under #research and #area/methods today"),
        "{display}"
    );

    let tags = cx.update_editor(|editor, _, cx| {
        editor
            .text_highlights(HighlightKey::MarkdownLivePreview(TAG), cx)
            .map_or(0, |(_, ranges)| ranges.len())
    });
    assert_eq!(tags, 2, "only the two real tags should be styled");
}

#[gpui::test]
async fn test_headings_are_never_read_as_tags(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        # Heading One

        ### Heading Three
    "});
    cx.executor().run_until_parked();

    let tags = cx.update_editor(|editor, _, cx| {
        editor
            .text_highlights(HighlightKey::MarkdownLivePreview(TAG), cx)
            .map_or(0, |(_, ranges)| ranges.len())
    });
    assert_eq!(tags, 0);
}

#[gpui::test]
async fn test_footnotes_conceal_references_and_mute_definitions(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line
        a claim[^1] and another[^note] here
        code stays raw: `[^2]`
        not a footnote: [^ spaced]

        [^1]: The first note.
        [^note]: The second note.
    "});
    cx.executor().run_until_parked();

    let display = cx.display_text();
    assert!(display.contains("a claim⋯ and another⋯ here"), "{display}");
    assert!(display.contains("code stays raw: [^2]"), "{display}");
    assert!(display.contains("not a footnote: [^ spaced]"), "{display}");

    // Definitions keep their marker on screen, muted rather than concealed:
    // a bare paragraph would not say which footnote it defines.
    assert!(display.contains("[^1]: The first note."), "{display}");

    let markers = cx.update_editor(|editor, _, cx| {
        let markers = extract_markers(editor, cx).expect("markdown buffer should produce markers");
        let references = markers
            .inline
            .iter()
            .filter(|marker| matches!(marker.kind, InlineKind::Footnote { .. }))
            .count();
        (references, markers.definition_ranges.len())
    });
    assert_eq!(markers.0, 2, "two references");
    assert_eq!(markers.1, 2, "two definition markers muted");

    // Touching a reference reveals its source.
    cx.set_state(indoc::indoc! {"
        plain line
        a claim[^ˇ1] and another[^note] here
    "});
    cx.executor().run_until_parked();
    assert!(
        cx.display_text().contains("a claim[^1] and another⋯ here"),
        "{}",
        cx.display_text()
    );
}

#[gpui::test]
async fn test_callouts_render_as_callout_blocks(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        > [!warning] Careful
        > This is the body.

        > an ordinary quote
        > stays an ordinary quote
    "});
    cx.executor().run_until_parked();

    let kinds = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .expect("markdown buffer should produce markers")
            .blocks
            .iter()
            .map(|block| block.kind.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(kinds.len(), 2, "one callout and one plain quote");
    assert!(
        matches!(
            &kinds[0],
            BlockRenderKind::Callout {
                kind: CalloutKind::Warning,
                title,
                collapse: None,
                syntax: CalloutSyntax::Quote,
            } if title == "Careful"
        ),
        "expected a warning callout"
    );
    assert!(
        matches!(kinds[1], BlockRenderKind::Markdown),
        "a plain block quote must keep rendering as one"
    );
}

#[gpui::test]
async fn test_collapsed_callout_hides_its_body(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        > [!note]- Folded
        > Hidden body.

        > [!note]+ Open
        > Shown body.
    "});
    cx.executor().run_until_parked();

    let collapsed = cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .unwrap()
            .applied_blocks
            .iter()
            .map(|block| block.collapsed)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        collapsed,
        vec![true, false],
        "`-` starts collapsed, `+` starts expanded"
    );
}

#[test]
fn test_parse_callout_header() {
    let parse = parse_callout_header;

    // An untitled callout takes its type's name as the title, like Obsidian.
    assert!(matches!(
        parse("> [!note]"),
        Some((CalloutKind::Note, ref title, None)) if title == "Note"
    ));
    assert!(matches!(
        parse("> [!TIP] Try this"),
        Some((CalloutKind::Tip, ref title, None)) if title == "Try this"
    ));

    // Aliases collapse onto one look.
    assert!(matches!(
        parse("> [!tldr]"),
        Some((CalloutKind::Abstract, ..))
    ));
    assert!(matches!(
        parse("> [!faq]"),
        Some((CalloutKind::Question, ..))
    ));
    assert!(matches!(
        parse("> [!caution]"),
        Some((CalloutKind::Warning, ..))
    ));

    // Collapse suffixes.
    assert!(matches!(parse("> [!note]- x"), Some((_, _, Some(true)))));
    assert!(matches!(parse("> [!note]+ x"), Some((_, _, Some(false)))));
    // The fold character binds to the `]`; a title may still open with a dash.
    assert!(matches!(
        parse("> [!note] - a dash"),
        Some((_, ref title, None)) if title == "- a dash"
    ));

    // An unknown type is still a callout, styled as a note.
    assert!(matches!(
        parse("> [!recipe] Pasta"),
        Some((CalloutKind::Note, ..))
    ));

    // Not callouts.
    assert!(parse("> just a quote").is_none());
    assert!(parse("> [!two words] x").is_none());
    assert!(parse("> [!unclosed").is_none());
    assert!(parse("[!note] no quote marker").is_none());
}

#[test]
fn test_callout_body_strips_quote_prefixes() {
    assert_eq!(
        callout_body("> [!note] Title\n> first\n> - item\n>\n> last"),
        "first\n- item\n\nlast"
    );
    // Reference definitions are appended past the quote's own text and carry
    // no `>`; they must survive the strip.
    assert_eq!(
        callout_body("> [!note]\n> see [ref]\n\n[ref]: https://example.com"),
        "see [ref]\n\n[ref]: https://example.com"
    );
    assert_eq!(callout_body("> [!note] Title"), "");
}

#[gpui::test]
async fn test_note_embeds_extract_as_embed_blocks(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        ![[Some Note]]

        ![[Some Note#Method]]

        ![[photo.png]]

        inline ![[Some Note]] stays raw
    "});
    cx.executor().run_until_parked();

    let kinds = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .expect("markdown buffer should produce markers")
            .blocks
            .iter()
            .map(|block| block.kind.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(kinds.len(), 3, "an inline embed must not become a block");
    assert!(
        matches!(&kinds[0], BlockRenderKind::Embed { target, section: None } if target == "Some Note"),
        "a bare note embed"
    );
    assert!(
        matches!(
            &kinds[1],
            BlockRenderKind::Embed { target, section: Some(section) }
                if target == "Some Note" && section == "Method"
        ),
        "a section embed"
    );
    assert!(
        matches!(kinds[2], BlockRenderKind::Image { .. }),
        "an image target must still render as an image"
    );

    // The inline embed keeps its source on screen rather than disappearing.
    assert!(
        cx.display_text()
            .contains("inline ![[Some Note]] stays raw"),
        "{}",
        cx.display_text()
    );
}

#[test]
fn test_embed_section_extraction() {
    let note = indoc::indoc! {"
        # Title

        Intro text.

        ## Method

        The method body.

        ### Detail

        Nested detail.

        ## Results

        Results body.
    "};

    let method = embed_section(note, "Method").expect("the heading exists");
    assert!(method.contains("The method body."), "{method}");
    // A deeper heading belongs to the section; a sibling ends it.
    assert!(method.contains("Nested detail."), "{method}");
    assert!(!method.contains("Results body."), "{method}");

    // The last section runs to the end of the note.
    let results = embed_section(note, "Results").expect("the heading exists");
    assert!(results.contains("Results body."), "{results}");

    // Matching ignores case, and a missing heading is reported rather than
    // silently embedding the whole note.
    assert!(embed_section(note, "method").is_some());
    assert!(embed_section(note, "Nowhere").is_none());
}

#[gpui::test]
async fn test_resolve_embed_target(cx: &mut TestAppContext) {
    init_test(cx);
    use project::Fs as _;

    let fs = project::FakeFs::new(cx.executor());
    for directory in [
        "/vault",
        "/vault/notes",
        "/vault/notes/deep",
        "/vault/archive",
    ] {
        fs.create_dir(directory.as_ref())
            .await
            .expect("failed to create the test directory");
    }
    for path in [
        "/vault/Index.md",
        "/vault/notes/Method.md",
        "/vault/notes/deep/Method.md",
        "/vault/archive/Index.md",
        "/vault/Index.qmd",
        "/vault/notes/Analysis.qmd",
    ] {
        fs.insert_file(path, Vec::new()).await;
    }
    let project = project::Project::test(fs, ["/vault".as_ref()], cx).await;

    let resolve =
        |directory: Option<&'static str>, target: &'static str, cx: &mut TestAppContext| {
            let project = project.clone();
            cx.update(|cx| {
                resolve_embed_target(&project, directory.map(Path::new), target, cx)
                    .map(|(_, absolute)| absolute)
            })
        };

    // A bare name prefers the note beside the embedding one over a deeper match.
    assert_eq!(
        resolve(Some("/vault/notes"), "Method", cx),
        Some(PathBuf::from("/vault/notes/Method.md"))
    );
    // With no directory to prefer, the shallowest match wins.
    assert_eq!(
        resolve(None, "Index", cx),
        Some(PathBuf::from("/vault/Index.md"))
    );
    // A target that spells out a path matches that path exactly, beating the
    // shallower note of the same name.
    assert_eq!(
        resolve(None, "archive/Index", cx),
        Some(PathBuf::from("/vault/archive/Index.md"))
    );
    // The `.md` extension is implied but may be written out.
    assert_eq!(
        resolve(None, "notes/Method.md", cx),
        Some(PathBuf::from("/vault/notes/Method.md"))
    );
    // Quarto documents are notes too. A bare name still prefers the `.md`
    // note, whose path matches it in full; spelling out `.qmd` picks the
    // Quarto document.
    assert_eq!(
        resolve(None, "Analysis", cx),
        Some(PathBuf::from("/vault/notes/Analysis.qmd"))
    );
    assert_eq!(
        resolve(Some("/vault"), "Index", cx),
        Some(PathBuf::from("/vault/Index.md"))
    );
    assert_eq!(
        resolve(None, "Index.qmd", cx),
        Some(PathBuf::from("/vault/Index.qmd"))
    );
    assert_eq!(resolve(None, "Nowhere", cx), None);
}

/// Clicks the center of a rendered element located by its debug selector.
fn click_debug_element(cx: &mut EditorTestContext, selector: &'static str) {
    let bounds = cx
        .cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not rendered"));
    cx.cx.simulate_mouse_down(
        bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.cx.simulate_mouse_up(
        bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();
}

fn callout_collapse_states(cx: &mut EditorTestContext) -> Vec<bool> {
    cx.update_editor(|editor, _, _| {
        editor
            .addon::<LivePreviewAddon>()
            .unwrap()
            .applied_blocks
            .iter()
            .map(|block| block.collapsed)
            .collect()
    })
}

#[gpui::test]
async fn test_clicking_a_callout_title_toggles_it(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        > [!danger]- Folded
        > Hidden body.
    "});
    cx.executor().run_until_parked();
    assert_eq!(callout_collapse_states(&mut cx), vec![true]);

    // Expanding must not also reveal the source: the title claims the click,
    // so the widget stays on screen instead of dissolving into markdown.
    click_debug_element(&mut cx, "mdlp-callout-title-Folded");
    assert_eq!(callout_collapse_states(&mut cx), vec![false]);
    assert!(
        !cx.display_text().contains("[!danger]"),
        "{}",
        cx.display_text()
    );

    click_debug_element(&mut cx, "mdlp-callout-title-Folded");
    assert_eq!(callout_collapse_states(&mut cx), vec![true]);
}

#[gpui::test]
async fn test_clicking_a_plain_callout_title_reveals_its_source(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        > [!note] Plain
        > Body text.
    "});
    cx.executor().run_until_parked();
    assert!(!cx.display_text().contains("[!note]"), "starts rendered");

    // A callout with no `+`/`-` is not collapsible, so its title falls
    // through to the wrapper and reveals the markdown for editing.
    click_debug_element(&mut cx, "mdlp-callout-title-Plain");
    assert!(
        cx.display_text().contains("> [!note] Plain"),
        "{}",
        cx.display_text()
    );
}

/// An editor over a real project, which transclusion needs: a target is a
/// note name resolved against the project's worktrees, not a path resolved
/// against the buffer's directory, so an editor with no project can only ever
/// report the target missing.
async fn markdown_vault_test_context<'a>(
    cx: &'a mut TestAppContext,
    files: &[(&'static str, &'static str)],
    open: &str,
) -> (
    Entity<Editor>,
    Arc<project::FakeFs>,
    &'a mut gpui::VisualTestContext,
) {
    use project::Fs as _;

    init_test(cx);
    let fs = project::FakeFs::new(cx.executor());
    fs.create_dir("/vault".as_ref())
        .await
        .expect("failed to create the vault");
    for (path, content) in files {
        fs.insert_file(format!("/vault/{path}"), content.as_bytes().to_vec())
            .await;
    }
    let project = project::Project::test(fs.clone(), ["/vault".as_ref()], cx).await;

    let registry = project.read_with(cx, |project, _| project.languages().clone());
    registry.add(language::markdown_lang());
    registry.add(markdown_inline_lang());

    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer(format!("/vault/{open}"), cx)
        })
        .await
        .expect("failed to open the note");
    cx.executor().run_until_parked();

    let (editor, cx) = cx.add_window_view({
        let project = project.clone();
        |window, cx| Editor::for_buffer(buffer, Some(project), window, cx)
    });
    cx.run_until_parked();
    (editor, fs, cx)
}

/// The markdown a transclusion widget is currently drawing, or the state it is
/// reporting instead. Read from the applied block's source, which is where
/// `EmbedState::reuse_key` records what reached the screen.
fn embed_block_sources(editor: &Entity<Editor>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    editor.update(cx, |editor, _| {
        editor
            .addon::<LivePreviewAddon>()
            .unwrap()
            .applied_blocks
            .iter()
            .filter(|block| block.source.starts_with('\u{0}'))
            .map(|block| block.source.clone())
            .collect()
    })
}

#[gpui::test]
async fn test_an_embed_loads_its_target_and_redraws(cx: &mut TestAppContext) {
    use project::Fs as _;

    let (editor, fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Note.md", "Opening line.\n\n![[Method]]\n"),
            ("Method.md", "# Method\n\nWe sampled 40 participants.\n"),
        ],
        "Note.md",
    )
    .await;

    let sources = embed_block_sources(&editor, cx);
    assert_eq!(sources.len(), 1, "one transclusion block");
    assert!(
        sources[0].contains("We sampled 40 participants."),
        "the load never reached the screen: {:?}",
        sources[0]
    );

    // Changing the target on disk evicts its cache entry and redraws, so an
    // embed does not keep showing a note that has since been edited.
    fs.save(
        "/vault/Method.md".as_ref(),
        &"# Method\n\nWe sampled 80 participants.\n".into(),
        Default::default(),
    )
    .await
    .expect("failed to rewrite the target");
    cx.run_until_parked();

    let sources = embed_block_sources(&editor, cx);
    assert!(
        sources[0].contains("We sampled 80 participants."),
        "a target edited on disk kept showing its old text: {:?}",
        sources[0]
    );
}

#[gpui::test]
async fn test_an_unresolved_embed_reports_itself(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[("Note.md", "Opening line.\n\n![[Nowhere]]\n")],
        "Note.md",
    )
    .await;

    let sources = embed_block_sources(&editor, cx);
    assert_eq!(sources.len(), 1, "a missing target still draws a block");
    assert!(
        sources[0].contains("missing"),
        "expected the missing state, got {:?}",
        sources[0]
    );
}

/// The keys carried by a highlight namespace, as buffer text, so citation
/// tests can assert which keys resolved rather than counting ranges.
fn highlighted_texts(
    editor: &Entity<Editor>,
    key: usize,
    cx: &mut gpui::VisualTestContext,
) -> Vec<String> {
    editor.update(cx, |editor, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor
            .text_highlights(HighlightKey::MarkdownLivePreview(key), cx)
            .map_or(Vec::new(), |(_, ranges)| {
                ranges
                    .iter()
                    .map(|range| snapshot.text_for_range(range.clone()).collect())
                    .collect()
            })
    })
}

#[gpui::test]
async fn test_references_heading_lists_the_cited_works(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            (
                "Note.md",
                "---\ncsl: apa\n---\n\nAs shown in [@vaswani2017attention].\n\n## References\n",
            ),
            (
                "refs.bib",
                concat!(
                    "@article{vaswani2017attention,\n  title = {Attention Is All You Need},\n",
                    "  author = {Vaswani, Ashish and Shazeer, Noam},\n  date = {2017},\n",
                    "  journaltitle = {NeurIPS},\n}\n",
                    "@book{uncited1984,\n  title = {Not Cited},\n  author = {Nobody, Ann},\n",
                    "  date = {1984},\n}\n"
                ),
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let items = editor
        .read_with(cx, |editor, _| {
            let addon = editor
                .addon::<LivePreviewAddon>()
                .expect("live preview addon");
            let markers = addon.markers.clone().expect("markers are extracted");
            markers.blocks.iter().find_map(|block| match &block.kind {
                BlockRenderKind::References { items, .. } => Some(items.clone()),
                _ => None,
            })
        })
        .expect("the References heading becomes a references block");
    assert_eq!(items.len(), 1, "only cited works are listed: {items:?}");
    assert_eq!(items[0].0.as_ref(), "vaswani2017attention");
    assert!(
        items[0]
            .1
            .starts_with("Vaswani, A., & Shazeer, N. (2017). Attention Is All You Need."),
        "{}",
        items[0].1
    );
}

#[gpui::test]
async fn test_cite_keys_resolve_against_the_vault_bibliography(cx: &mut TestAppContext) {
    use project::Fs as _;

    let (editor, fs, cx) = markdown_vault_test_context(
        cx,
        &[
            (
                "Note.md",
                "As shown in [@smith2020] and [@missing2024].\n",
            ),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study},\n  author = {Smith, Jane},\n  year = {2020},\n}\n",
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    assert_eq!(
        highlighted_texts(&editor, CITATION, cx),
        vec!["@smith2020"],
        "the key present in refs.bib keeps the citation chip"
    );
    assert_eq!(
        highlighted_texts(&editor, CITATION_UNKNOWN, cx),
        vec!["@missing2024"],
        "the key absent from refs.bib is flagged unresolved"
    );

    // Adding the missing entry to the `.bib` clears the flag without
    // touching the note: the worktree change reloads the index and the
    // bibliography observer restyles.
    fs.save(
        "/vault/refs.bib".as_ref(),
        &concat!(
            "@article{smith2020,\n  title = {A Study},\n  author = {Smith, Jane},\n  year = {2020},\n}\n",
            "@article{missing2024,\n  title = {Found},\n  year = {2024},\n}\n"
        )
        .into(),
        Default::default(),
    )
    .await
    .expect("failed to update refs.bib");
    cx.run_until_parked();

    let mut resolved = highlighted_texts(&editor, CITATION, cx);
    resolved.sort();
    assert_eq!(
        resolved,
        vec!["@missing2024", "@smith2020"],
        "both keys resolve after the bib gains the entry"
    );
    assert_eq!(
        highlighted_texts(&editor, CITATION_UNKNOWN, cx),
        Vec::<String>::new()
    );
}

#[gpui::test]
async fn test_citations_stay_plain_without_a_bibliography(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[("Note.md", "A hunch [@unverified] in a vault with no bib.\n")],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    assert_eq!(
        highlighted_texts(&editor, CITATION, cx),
        vec!["@unverified"],
        "citations keep the ordinary chip"
    );
    assert_eq!(
        highlighted_texts(&editor, CITATION_UNKNOWN, cx),
        Vec::<String>::new(),
        "no bibliography means no unresolved flags"
    );
}

#[gpui::test]
async fn test_citation_completion_offers_bib_keys(cx: &mut TestAppContext) {
    use editor::CompletionProvider as _;

    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Note.md", "cite [@smi"),
            (
                "refs.bib",
                concat!(
                    "@article{smith2020,\n  title = {A Study of Things},\n  author = {Smith, Jane},\n  year = {2020},\n}\n",
                    "@book{knuth1984,\n  title = {The Book},\n  year = {1984},\n}\n"
                ),
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let task = editor.update_in(cx, |editor, window, cx| {
        let project = editor
            .project()
            .expect("vault editor has a project")
            .clone();
        let provider = CitationCompletionProvider::new(project, cx);
        let buffer = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .expect("single buffer");
        let position = buffer.read(cx).anchor_before("cite [@smi".len());
        provider.completions(
            &buffer,
            position,
            editor::CompletionContext {
                trigger_kind: lsp::CompletionTriggerKind::INVOKED,
                trigger_character: None,
            },
            window,
            cx,
        )
    });
    let responses = task.await.expect("completions succeed");

    let completions: Vec<_> = responses
        .into_iter()
        .flat_map(|response| response.completions)
        .collect();
    let mut keys: Vec<_> = completions
        .iter()
        .map(|completion| completion.new_text.clone())
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["knuth1984", "smith2020"],
        "every bib entry is offered; the menu filters as the user types"
    );

    // The replacement covers only the typed key fragment, not the `@`, so
    // accepting a completion yields `[@smith2020` rather than doubling up.
    let smith = completions
        .iter()
        .find(|completion| completion.new_text == "smith2020")
        .expect("smith2020 offered");
    editor.update(cx, |editor, cx| {
        let buffer = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .expect("single buffer");
        let buffer = buffer.read(cx);
        let replaced = {
            use text::ToOffset as _;
            smith.replace_range.start.to_offset(buffer)..smith.replace_range.end.to_offset(buffer)
        };
        assert_eq!(&buffer.text()[replaced], "smi");
    });
}

/// A vault often holds several copies of one master bibliography (a
/// `references.bib` per paper); a key defined in many files is still one
/// citation and must appear once in the menu.
#[gpui::test]
async fn test_duplicate_bib_keys_complete_once(cx: &mut TestAppContext) {
    use editor::CompletionProvider as _;

    let shared = "@article{smith2020,\n  title = {A Study},\n  year = {2020},\n}\n";
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Note.md", "cite [@smi"),
            ("refs.bib", shared),
            ("paper-copy.bib", shared),
            ("another-copy.bib", shared),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let task = editor.update_in(cx, |editor, window, cx| {
        let project = editor
            .project()
            .expect("vault editor has a project")
            .clone();
        let provider = CitationCompletionProvider::new(project, cx);
        let buffer = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .expect("single buffer");
        let position = buffer.read(cx).anchor_before("cite [@smi".len());
        provider.completions(
            &buffer,
            position,
            editor::CompletionContext {
                trigger_kind: lsp::CompletionTriggerKind::INVOKED,
                trigger_character: None,
            },
            window,
            cx,
        )
    });
    let responses = task.await.expect("completions succeed");

    let keys: Vec<_> = responses
        .into_iter()
        .flat_map(|response| response.completions)
        .map(|completion| completion.new_text)
        .collect();
    assert_eq!(
        keys,
        vec!["smith2020"],
        "a key defined in three .bib files is offered exactly once"
    );
}

/// Pandoc also allows in-text citations with no brackets (`@key argues`),
/// which is what accepting a bare `@` completion produces. They verify
/// exactly like bracketed ones — chip when resolved, red flag when not —
/// while emails, infix `@`, and code spans never register at all.
#[gpui::test]
async fn test_bare_in_text_citations_chip_and_flag_like_bracketed(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            (
                "Note.md",
                "Bare: @smith2020 argues this, though @somehandle disagrees, \
                 and me@example.com or `@smith2020` never chip.\n",
            ),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study},\n  year = {2020},\n}\n",
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    assert_eq!(
        highlighted_texts(&editor, CITATION, cx),
        vec!["@smith2020"],
        "the bare key that resolves chips"
    );
    assert_eq!(
        highlighted_texts(&editor, CITATION_UNKNOWN, cx),
        vec!["@somehandle"],
        "the bare key that resolves to nothing flags, like a bracketed one"
    );
}

const QUARTO_CROSS_REFERENCES: &str = "See @fig-plot and [@tbl-a; @tbl-b], as @sec-intro and \
     [@smith2020] show. @Fig-plot opens a sentence, while @fig- and @nonsense-x are not \
     cross-references.\n";
const QUARTO_BIBLIOGRAPHY: &str =
    "@article{smith2020,\n  title = {A Study},\n  year = {2020},\n}\n";

/// A `.qmd` file opens as Markdown through the shipped `file_types` default,
/// and Quarto's cross-references (`@fig-…`, `[@tbl-…]`), which Quarto
/// resolves itself, are neither citation chips nor unresolved-key flags.
#[gpui::test]
async fn test_quarto_documents_preview_with_cross_references_left_plain(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Paper.qmd", QUARTO_CROSS_REFERENCES),
            ("refs.bib", QUARTO_BIBLIOGRAPHY),
        ],
        "Paper.qmd",
    )
    .await;
    cx.run_until_parked();

    let language = editor.read_with(cx, |editor, cx| {
        editor
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).language().map(|language| language.name()))
    });
    assert_eq!(language, Some(LanguageName::new("Markdown")));
    assert_eq!(highlighted_texts(&editor, CITATION, cx), vec!["@smith2020"]);
    let mut unknown = highlighted_texts(&editor, CITATION_UNKNOWN, cx);
    unknown.sort();
    assert_eq!(
        unknown,
        vec!["@fig", "@nonsense-x"],
        "only keys that are not cross-references are checked against refs.bib"
    );
}

/// The same text in a plain note keeps the citation reading, so a `.bib` key
/// that happens to look like `sec-2020` still resolves there.
#[gpui::test]
async fn test_cross_reference_shaped_keys_stay_citations_outside_quarto(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Note.md", QUARTO_CROSS_REFERENCES),
            ("refs.bib", QUARTO_BIBLIOGRAPHY),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let mut unknown = highlighted_texts(&editor, CITATION_UNKNOWN, cx);
    unknown.sort();
    assert_eq!(
        unknown,
        vec![
            "@Fig-plot",
            "@fig",
            "@fig-plot",
            "@nonsense-x",
            "@sec-intro",
            "@tbl-a",
            "@tbl-b"
        ]
    );
}

/// Everything Quarto-specific below, as one document. It opens with a plain
/// line so the cursor, parked at the start, touches none of it.
const QUARTO_SYNTAX: &str = "\
Intro line.

## Methods {#sec-methods}

::: {.callout-note title=\"Read first\"}
A note body.
:::

::: {.callout-tip}
## Lifted title

A tip body.
:::

::: callout-important
Important body.
:::

::: {.callout-caution collapse=\"true\"}
Folded body.
:::

::: {.column-margin}
::: {.callout-warning}
Nested in a plain div.
:::
:::

```markdown
::: {.callout-note}
Inside a code block.
:::
```

| Stone | Ratio |
|-------|-------|
| Duan  | 0.82  |

: Grinding ratios {#tbl-ratios}

See [the stone]{.smallcaps} and $\\frac{a}{b}$, {not attributes}, {#id} mid-line.

::: {.callout-note}
Never closed.
";

fn callouts(
    editor: &Entity<Editor>,
    cx: &mut gpui::VisualTestContext,
) -> Vec<(CalloutKind, String, Option<bool>, CalloutSyntax)> {
    editor.update(cx, |editor, cx| {
        extract_markers(editor, cx)
            .expect("markdown buffer should produce markers")
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockRenderKind::Callout {
                    kind,
                    title,
                    collapse,
                    syntax,
                } => Some((*kind, title.clone(), *collapse, *syntax)),
                _ => None,
            })
            .collect()
    })
}

/// Quarto's `::: {.callout-*}` fenced divs render as callout cards, with
/// Quarto's own title rules and colors. Fences inside a code block, a div
/// that is not a callout, and a callout never closed stay as written.
#[gpui::test]
async fn test_quarto_callouts_render_as_callout_cards(cx: &mut TestAppContext) {
    let (editor, _fs, cx) =
        markdown_vault_test_context(cx, &[("Paper.qmd", QUARTO_SYNTAX)], "Paper.qmd").await;
    cx.run_until_parked();

    let div = |title_from_heading| CalloutSyntax::QuartoDiv { title_from_heading };
    assert_eq!(
        callouts(&editor, cx),
        vec![
            (
                CalloutKind::Note,
                "Read first".to_string(),
                None,
                div(false)
            ),
            (
                CalloutKind::Tip,
                "Lifted title".to_string(),
                None,
                div(true)
            ),
            (
                CalloutKind::Danger,
                "Important".to_string(),
                None,
                div(false)
            ),
            (
                CalloutKind::Warning,
                "Caution".to_string(),
                Some(true),
                div(false)
            ),
            (
                CalloutKind::Warning,
                "Warning".to_string(),
                None,
                div(false)
            ),
        ]
    );
}

/// The same text in a plain note renders exactly as before: Pandoc's fenced
/// divs and attribute blocks are not Markdown, so `.md` keeps them as text.
#[gpui::test]
async fn test_quarto_syntax_stays_text_in_a_plain_note(cx: &mut TestAppContext) {
    let (editor, _fs, cx) =
        markdown_vault_test_context(cx, &[("Note.md", QUARTO_SYNTAX)], "Note.md").await;
    cx.run_until_parked();

    assert_eq!(callouts(&editor, cx), Vec::new());
    let display = editor.update(cx, |editor, cx| editor.display_text(cx));
    for attribute in [
        "{#sec-methods}",
        "{#tbl-ratios}",
        "{.smallcaps}",
        "::: {.callout-tip}",
    ] {
        assert!(
            display.contains(attribute),
            "{attribute} missing from:\n{display}"
        );
    }
}

/// Attribute blocks are hidden in a Quarto document, each revealed when the
/// cursor touches it; braces that are not attributes stay.
#[gpui::test]
async fn test_quarto_attributes_hide_until_touched(cx: &mut TestAppContext) {
    let (editor, _fs, cx) =
        markdown_vault_test_context(cx, &[("Paper.qmd", QUARTO_SYNTAX)], "Paper.qmd").await;
    cx.run_until_parked();

    let display = editor.update(cx, |editor, cx| {
        editor.display_text(cx).replace('\u{200b}', "")
    });
    for hidden in ["{#sec-methods}", "{#tbl-ratios}", "{.smallcaps}"] {
        assert!(
            !display.contains(hidden),
            "{hidden} still shown in:\n{display}"
        );
    }
    assert!(
        display.contains("Methods\n"),
        "the heading keeps its text:\n{display}"
    );
    assert!(display.contains(": Grinding ratios\n"), "{display}");
    for kept in ["{not attributes}", "{#id} mid-line", "::: {.column-margin}"] {
        assert!(display.contains(kept), "{kept} was hidden:\n{display}");
    }

    // Touching the heading's attribute reveals it, as other syntax reveals.
    editor.update_in(cx, |editor, window, cx| {
        let offset = QUARTO_SYNTAX
            .find("{#sec-methods}")
            .expect("fixture has the heading");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(offset + 2)..MultiBufferOffset(offset + 2)])
        });
    });
    cx.run_until_parked();
    let display = editor.update(cx, |editor, cx| {
        editor.display_text(cx).replace('\u{200b}', "")
    });
    assert!(display.contains("{#sec-methods}"), "{display}");
}

#[test]
fn test_quarto_div_openers() {
    let callout = |kind, name: &str, title: Option<&str>, collapse| {
        Some(Some(QuartoCallout {
            kind,
            name: name.to_string(),
            title: title.map(str::to_string),
            collapse,
        }))
    };
    assert_eq!(
        parse_quarto_div_opener("::: {.callout-note}"),
        callout(CalloutKind::Note, "note", None, None)
    );
    assert_eq!(
        parse_quarto_div_opener(
            ":::: {#c1 .callout-warning title='Two words' collapse=false} ::::"
        ),
        callout(
            CalloutKind::Warning,
            "warning",
            Some("Two words"),
            Some(false)
        )
    );
    assert_eq!(
        parse_quarto_div_opener("::: callout-tip"),
        callout(CalloutKind::Tip, "tip", None, None)
    );
    assert_eq!(parse_quarto_div_opener("::: {.column-margin}"), Some(None));
    assert_eq!(parse_quarto_div_opener(":::"), None, "a closing fence");
    assert_eq!(
        parse_quarto_div_opener(":: {.callout-note}"),
        None,
        "two colons"
    );
    assert_eq!(parse_quarto_div_opener("::: two words"), None);
    assert_eq!(parse_quarto_div_opener("text ::: {.callout-note}"), None);
}

#[test]
fn test_quarto_callout_body() {
    let source = "::: {.callout-tip}\n## Lifted\n\nBody line.\n:::\n\n[ref]: https://example.com";
    assert_eq!(
        quarto_callout_body(source, true),
        "\nBody line.\n\n[ref]: https://example.com"
    );
    assert_eq!(
        quarto_callout_body(source, false),
        "## Lifted\n\nBody line.\n\n[ref]: https://example.com"
    );
}

#[test]
fn test_quarto_attribute_spans() {
    let spans = |text: &str| {
        quarto_attribute_spans(text)
            .into_iter()
            .map(|span| text[span].to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(spans("Methods {#sec-methods}"), vec![" {#sec-methods}"]);
    assert_eq!(spans(": Caption {#tbl-a}  "), vec![" {#tbl-a}"]);
    assert_eq!(
        spans("![A stone](a.png){#fig-a width=50%}"),
        vec!["{#fig-a width=50%}"]
    );
    assert_eq!(spans("[small]{.smallcaps} text"), vec!["{.smallcaps}"]);
    assert_eq!(spans("Two\nlines {#a}\nthree"), vec![" {#a}"]);
    assert!(spans("$\\frac{a}{b}$ and x{.5} and \\mathbb{R}").is_empty());
    assert!(spans("prose {like this} and {#id} mid-line").is_empty());
    assert!(spans("a {#broken").is_empty());
    assert!(
        spans("::: {.column-margin}").is_empty(),
        "a div fence keeps its attributes"
    );
}

/// Outside markdown the provider is a pass-through: `@` never triggers the
/// citation menu, and a completion request yields no cite keys even with a
/// populated bibliography — code buffers must feel exactly as before.
#[gpui::test]
async fn test_citation_provider_delegates_outside_markdown(cx: &mut TestAppContext) {
    use editor::CompletionProvider as _;

    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("notes.txt", "plain text @"),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study},\n  year = {2020},\n}\n",
            ),
        ],
        "notes.txt",
    )
    .await;
    cx.run_until_parked();

    let (triggers, task) = editor.update_in(cx, |editor, window, cx| {
        let project = editor.project().expect("has project").clone();
        let provider = CitationCompletionProvider::new(project, cx);
        let buffer = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .expect("single buffer");
        let position = buffer.read(cx).anchor_before("plain text @".len());
        let triggers = provider.is_completion_trigger(&buffer, position, "@", false, cx);
        let task = provider.completions(
            &buffer,
            position,
            editor::CompletionContext {
                trigger_kind: lsp::CompletionTriggerKind::INVOKED,
                trigger_character: None,
            },
            window,
            cx,
        );
        (triggers, task)
    });
    assert!(
        !triggers,
        "@ in a non-markdown buffer must not open the menu"
    );

    let responses = task.await.expect("delegated completions succeed");
    let cite_keys: Vec<_> = responses
        .into_iter()
        .flat_map(|response| response.completions)
        .filter(|completion| completion.new_text == "smith2020")
        .collect();
    assert!(
        cite_keys.is_empty(),
        "a non-markdown buffer must get no cite-key completions"
    );
}

/// Hovering a resolved cite key serves the reference card through the
/// wrapped semantics provider; anywhere else the provider delegates, so LSP
/// hovers keep working.
#[gpui::test]
async fn test_hovering_a_cite_key_shows_the_reference_card(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Note.md", "See [@smith2020] and email me@smith2020 here.\n"),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study of Things},\n  author = {Smith, Jane},\n  year = {2020},\n}\n",
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let hover_on = |editor: &Entity<Editor>, cx: &mut gpui::VisualTestContext, offset: usize| {
        editor.update(cx, |editor, cx| {
            let provider = editor
                .semantics_provider()
                .expect("editor has a semantics provider");
            let buffer = editor
                .buffer()
                .read(cx)
                .as_singleton()
                .expect("single buffer");
            let position = buffer.read(cx).anchor_before(offset);
            provider.hover(&buffer, position, cx)
        })
    };

    // On the key: the reference card, immediately.
    let task = hover_on(&editor, cx, "See [@smi".len()).expect("citation hover produced");
    let hovers = task.await.expect("citation hover resolves");
    let text = hovers
        .first()
        .and_then(|hover| hover.contents.first())
        .map(|block| block.text.clone())
        .unwrap_or_default();
    // The card is the reference rendered in the note's CSL style (APA when
    // the frontmatter names none), plus its in-text form.
    assert!(
        text.contains("Smith, J. (2020). A Study of Things.")
            && text.contains("**In text:** (Smith, 2020)"),
        "hover card should carry the rendered reference, got {text:?}"
    );

    // On the email's lookalike key: no card (the request delegates).
    if let Some(task) = hover_on(&editor, cx, "See [@smith2020] and email me@smi".len()) {
        let hovers = task.await.unwrap_or_default();
        assert!(
            hovers.iter().all(|hover| {
                hover
                    .contents
                    .iter()
                    .all(|block| !block.text.contains("A Study of Things"))
            }),
            "an email must not get a reference card"
        );
    }

    // End to end: the editor's own hover pipeline pops the card.
    editor.update_in(cx, |editor, window, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let anchor = snapshot.anchor_before(MultiBufferOffset("See [@smi".len()));
        editor::hover_popover::hover_at(editor, Some(anchor), None, window, cx);
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    cx.run_until_parked();
    let popovers = editor.update(cx, |editor, _| editor.hover_state.info_popovers.len());
    assert_eq!(popovers, 1, "the hover popover should be on screen");
}

/// Deleting a whole `.bib` file drops its keys from the index the way
/// deleting one entry does: keys only it provided flag red, keys other
/// files still carry keep their chips.
#[gpui::test]
async fn test_deleting_a_bib_file_flags_its_keys(cx: &mut TestAppContext) {
    use project::Fs as _;

    let (editor, fs, cx) = markdown_vault_test_context(
        cx,
        &[
            ("Note.md", "Both chip: [@kept2020] and [@doomed2021].\n"),
            (
                "kept.bib",
                "@article{kept2020,\n  title = {Kept},\n  year = {2020},\n}\n",
            ),
            (
                "doomed.bib",
                "@article{doomed2021,\n  title = {Doomed},\n  year = {2021},\n}\n",
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let mut resolved = highlighted_texts(&editor, CITATION, cx);
    resolved.sort();
    assert_eq!(resolved, vec!["@doomed2021", "@kept2020"]);

    fs.remove_file("/vault/doomed.bib".as_ref(), Default::default())
        .await
        .expect("failed to delete doomed.bib");
    cx.run_until_parked();

    assert_eq!(
        highlighted_texts(&editor, CITATION, cx),
        vec!["@kept2020"],
        "the surviving bib's key keeps its chip"
    );
    assert_eq!(
        highlighted_texts(&editor, CITATION_UNKNOWN, cx),
        vec!["@doomed2021"],
        "the deleted bib's key flags red"
    );
}

/// A `.bib` created after the project opened is discovered through the
/// worktree change event, not the initial scan — and its arrival also turns
/// verification on, so a key that sat unflagged in a bib-less vault gets its
/// verdict once entries exist.
#[gpui::test]
async fn test_a_bib_created_later_starts_resolving(cx: &mut TestAppContext) {
    let (editor, fs, cx) = markdown_vault_test_context(
        cx,
        &[("Note.md", "Cite [@late2020] and [@never2021].\n")],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let mut unverified = highlighted_texts(&editor, CITATION, cx);
    unverified.sort();
    assert_eq!(
        unverified,
        vec!["@late2020", "@never2021"],
        "with no bibliography, citations chip without verification"
    );

    fs.insert_file(
        "/vault/new.bib",
        b"@article{late2020,\n  title = {Late Arrival},\n  year = {2020},\n}\n".to_vec(),
    )
    .await;
    cx.run_until_parked();

    assert_eq!(
        highlighted_texts(&editor, CITATION, cx),
        vec!["@late2020"],
        "the new bib's key resolves"
    );
    assert_eq!(
        highlighted_texts(&editor, CITATION_UNKNOWN, cx),
        vec!["@never2021"],
        "verification turns on with the first entries"
    );
}

/// A citation arrives as one token through completion, so backspacing right
/// after `]` (or forward-deleting right before `[`) removes the whole group,
/// like the block widgets do. With the cursor inside the group, deletion
/// stays per-character so a key can still be edited.
#[gpui::test]
async fn test_backspace_after_a_citation_deletes_the_whole_group(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state("A claim [@doe2020]ˇ stands\n");
    cx.executor().run_until_parked();
    cx.dispatch_action(editor::actions::Backspace);
    cx.assert_editor_state("A claim ˇ stands\n");

    // One undo brings the whole citation back as one step.
    cx.dispatch_action(editor::actions::Undo);
    cx.assert_editor_state("A claim [@doe2020]ˇ stands\n");
    cx.dispatch_action(editor::actions::Backspace);
    cx.assert_editor_state("A claim ˇ stands\n");

    cx.set_state("A claim ˇ[@doe2020] stands\n");
    cx.executor().run_until_parked();
    cx.dispatch_action(editor::actions::Delete);
    cx.assert_editor_state("A claim ˇ stands\n");

    // Inside the group the ordinary one-character deletion still applies.
    cx.set_state("A claim [@doe2020ˇ] stands\n");
    cx.executor().run_until_parked();
    cx.dispatch_action(editor::actions::Backspace);
    cx.assert_editor_state("A claim [@doe202ˇ] stands\n");
}

#[gpui::test]
async fn test_citation_key_start_finds_pandoc_contexts(cx: &mut TestAppContext) {
    let cases: &[(&str, Option<usize>)] = &[
        // Bracketed and bare citations complete after their `@`.
        ("see [@smi", Some("see [@".len())),
        ("see @smi", Some("see @".len())),
        ("@smi", Some(1)),
        ("[@a; @b", Some("[@a; @".len())),
        // An email address or infix `@` is not a citation.
        ("write me@exa", None),
        // No `@` at all.
        ("see [smi", None),
    ];
    for (text, expected) in cases {
        let buffer = cx.new(|cx| language::Buffer::local(*text, cx));
        let start = cx.update(|cx| citations::citation_key_start(buffer.read(cx), text.len()));
        assert_eq!(start, *expected, "context detection for {text:?}");
    }
}

#[gpui::test]
async fn test_reveal_source_only_while_focused(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update(|window, _| window.activate_window());
    cx.set_state("# Tiˇtle\n\nsome **bold** text\n  wrapped \\\nhard  \nbroken\n");
    cx.executor().run_until_parked();
    let focused_heading = "# Title\n\nsome bold text\n  wrapped \\\nhard  \nbroken\n";
    assert_eq!(cx.display_text(), focused_heading);

    let editor = cx.editor.clone();
    cx.update(|window, cx| crate::reveal_source_only_while_focused(&editor, window, cx));
    cx.executor().run_until_parked();
    assert_eq!(
        cx.display_text(),
        focused_heading,
        "a focused editor still reveals at the cursor and keeps its lines"
    );

    cx.update(|window, cx| window.blur(cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    // The paragraph's soft break joins into a space, taking the next line's
    // indentation with it; the backslash and two-space hard breaks stay.
    let rendered = "Title\n\nsome bold text wrapped \\\nhard  \nbroken\n";
    assert_eq!(
        cx.display_text(),
        rendered,
        "an unfocused editor reveals nothing, wherever its cursor was left"
    );

    cx.update_editor(|editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([Point::new(2, 8)..Point::new(2, 8)]);
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), rendered);

    cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    assert_eq!(
        cx.display_text(),
        "Title\n\nsome **bold** text\n  wrapped \\\nhard  \nbroken\n"
    );
    assert_eq!(
        cx.buffer_text(),
        "# Title\n\nsome **bold** text\n  wrapped \\\nhard  \nbroken\n",
        "joining lines is display only"
    );
}

#[gpui::test]
async fn test_unfocused_editor_keeps_block_widget_rows(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update(|window, _| window.activate_window());
    let editor = cx.editor.clone();
    cx.update(|window, cx| crate::reveal_source_only_while_focused(&editor, window, cx));
    cx.executor().run_until_parked();

    // Each paragraph holds a line that a widget replaces. Joining a line
    // break next to one would pull prose onto the widget's row.
    for paragraph in [
        "text\n$$\na = b\n$$\nmore text",
        "text\n$$x$$\nmore",
        "text\n![alt](x.png)\nmore",
    ] {
        cx.set_state(&format!("{paragraph}\n\nˇtail"));
        cx.executor().run_until_parked();
        let focused = cx.display_text();

        cx.update(|window, cx| window.blur(cx));
        cx.executor().run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.executor().run_until_parked();
        assert_eq!(cx.display_text(), focused, "for {paragraph:?}");

        cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
        cx.executor().run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.executor().run_until_parked();
    }
}

#[gpui::test]
async fn test_click_into_unfocused_editor_reveals_on_mouse_up(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update(|window, _| window.activate_window());
    cx.set_state("ˇalpha beta\ngamma delta\n\ntail");
    let editor = cx.editor.clone();
    cx.update(|window, cx| crate::reveal_source_only_while_focused(&editor, window, cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // `delta` is on the second row until the lines join, so its joined
    // position is worked out from the monospace advance of the first row.
    let column = |cx: &mut EditorTestContext, column| {
        cx.pixel_position_for(editor::DisplayPoint::new(
            editor::display_map::DisplayRow(0),
            column,
        ))
    };
    let (start, end) = (column(&mut cx, 0), column(&mut cx, 10));
    let advance = (end.x - start.x) / 10.;
    let target = gpui::point(start.x + advance * 17.2, start.y);

    cx.update(|window, cx| window.blur(cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    let joined = "alpha beta gamma delta\n\ntail";
    assert_eq!(cx.display_text(), joined);
    // The blur was delivered by the draw above, so the joined layout is only
    // on screen, and hit-testable, after another.
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // With the lines joined, `delta` sits on the first row, where `target`
    // was measured. Until the button comes up nothing may move, or the drag
    // below would select up to wherever `delta` went.
    cx.cx
        .simulate_mouse_down(target, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), joined);

    let nudged = gpui::point(target.x + gpui::px(1.), target.y);
    cx.cx
        .simulate_mouse_move(nudged, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.cx
        .simulate_mouse_up(nudged, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), "alpha beta\ngamma delta\n\ntail");
    cx.assert_editor_state("alpha beta\ngamma ˇdelta\n\ntail");
}

// --- Contract tests ---
//
// These pin behavior this crate relies on from `editor` and `gpui` rather than
// behavior of its own. They exist so an upstream merge that changes those
// semantics fails here, loudly, instead of silently degrading live preview.

// `reveal_source_only_while_focused` learns about focus only from these two
// events, so an editor that stopped emitting either would leave a notebook
// cell stuck rendered or stuck revealing.
#[gpui::test]
async fn test_editor_emits_focused_and_blurred_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update(|window, _| window.activate_window());
    cx.executor().run_until_parked();
    let editor = cx.editor.clone();
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _subscription = cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(
            &editor,
            move |_, event: &editor::EditorEvent, _| match event {
                editor::EditorEvent::Focused => events.borrow_mut().push("focused"),
                editor::EditorEvent::Blurred => events.borrow_mut().push("blurred"),
                _ => {}
            },
        )
    });

    cx.update(|window, cx| window.blur(cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
    cx.executor().run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().run_until_parked();
    assert_eq!(*events.borrow(), ["blurred", "focused"]);
}

#[gpui::test]
async fn test_concealed_source_selection_with_unrelated_fold_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇabove\n**text**\nfold start\nfold end");
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        let buffer = editor.buffer().read(cx).snapshot(cx);
        editor.set_concealments(
            std::any::TypeId::of::<EditorTestContext>(),
            vec![editor::display_map::Concealment {
                range: buffer.anchor_before(Point::new(1, 0))
                    ..buffer.anchor_after(Point::new(1, 2)),
                placeholder: editor::display_map::FoldPlaceholder {
                    collapsed_text: Some("".into()),
                    ..Default::default()
                },
                content_key: 0,
            }],
            cx,
        );
        editor.fold_ranges(vec![Point::new(2, 0)..Point::new(3, 8)], false, window, cx);
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([Point::new(1, 0)..Point::new(1, 8)]);
        });
        let snapshot = editor.display_snapshot(cx);
        let selection = editor.selections.newest::<Point>(&snapshot);
        assert_eq!(selection.start, Point::new(1, 0));
        assert_eq!(selection.end, Point::new(1, 8));
    });
}

/// The minimap shares its parent's display map and so lays out live preview's
/// placeholders too. Only the font size each editor pushes as the inherited
/// text style keeps them at minimap scale instead of drawing buffer-sized
/// links and bullets over the minimap's rows (#103).
#[gpui::test]
async fn test_placeholder_sees_painting_editor_font_size_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇabove\nconcealed text\n");
    cx.executor().run_until_parked();

    let seen = Arc::new(Mutex::new(None));
    cx.update_editor(|editor, _, cx| {
        let buffer = editor.buffer().read(cx).snapshot(cx);
        let render_seen = seen.clone();
        editor.set_concealments(
            std::any::TypeId::of::<EditorTestContext>(),
            vec![editor::display_map::Concealment {
                range: buffer.anchor_before(Point::new(1, 0))
                    ..buffer.anchor_after(Point::new(1, 9)),
                placeholder: editor::display_map::FoldPlaceholder {
                    render: Arc::new(move |_, _, _| {
                        let seen = render_seen.clone();
                        at_editor_font_size(move |font_size, _| {
                            if let Ok(mut seen) = seen.lock() {
                                *seen = Some(font_size);
                            }
                            div().child("concealed").into_any_element()
                        })
                        .into_any_element()
                    }),
                    constrain_width: false,
                    collapsed_text: Some("concealed".into()),
                    ..Default::default()
                },
                content_key: 0,
            }],
            cx,
        );
    });
    cx.executor().run_until_parked();
    let buffer_font_size =
        cx.update(|_, cx| theme_settings::ThemeSettings::get_global(cx).buffer_font_size(cx));
    assert_eq!(*seen.lock().unwrap(), Some(buffer_font_size));

    // The minimap overrides its font size exactly like this.
    *seen.lock().unwrap() = None;
    cx.update_editor(|editor, _, cx| {
        editor.set_text_style_refinement(TextStyleRefinement {
            font_size: Some(gpui::px(5.).into()),
            ..Default::default()
        });
        cx.notify();
    });
    cx.executor().run_until_parked();
    assert_eq!(*seen.lock().unwrap(), Some(gpui::px(5.)));
}

/// Live preview relies on editor line styles changing vertical geometry without
/// changing logical row identity. If those coordinate transforms diverge, headings
/// render at the right size while cursors, hit-testing, and scrolling use the wrong row.
#[gpui::test]
async fn test_line_style_row_geometry_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇheading\nbody");
    cx.executor().run_until_parked();

    let style = editor::display_map::LineStyle {
        font_scale: 1.25,
        line_height: 1.5,
    };
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor.style_lines(
            HighlightKey::MarkdownLivePreview(usize::MAX),
            vec![
                snapshot.anchor_before(MultiBufferOffset(0))
                    ..snapshot.anchor_after(MultiBufferOffset("heading".len())),
            ],
            style,
            cx,
        );
    });
    cx.executor().run_until_parked();

    cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        assert_eq!(
            display.line_style_for_row(editor::display_map::DisplayRow(0)),
            Some(style)
        );
        assert!((display.visual_y_for_row(1.0) - 1.5).abs() <= 0.0001);
        assert!((display.visual_y_for_row(2.0) - 2.5).abs() <= 0.0001);
        assert!((display.row_for_visual_y(0.75) - 0.5).abs() <= 0.0001);
        assert!((display.row_for_visual_y(1.5) - 1.0).abs() <= 0.0001);
        assert_eq!(
            display.visual_line_height(editor::display_map::DisplayRow(0), gpui::px(20.0)),
            gpui::px(30.0)
        );
        assert!((display.row_after_visual_offset(0.5, 0.75) - 1.0).abs() <= 0.0001);
        assert!((display.max_scroll_row(1.0, 0.0) - 1.0).abs() <= 0.0001);
    });
}

#[gpui::test]
async fn test_line_style_text_and_pixel_geometry_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇheading\nheading");
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        let buffer = editor.buffer().read(cx).snapshot(cx);
        editor.style_lines(
            HighlightKey::MarkdownLivePreview(usize::MAX),
            vec![buffer.anchor_before(Point::new(0, 0))..buffer.anchor_after(Point::new(0, 7))],
            editor::display_map::LineStyle {
                font_scale: 1.5,
                line_height: 2.0,
            },
            cx,
        );
        let snapshot = editor.snapshot(window, cx);
        let details = editor.text_layout_details(window, cx);
        let base_height = editor
            .style(cx)
            .text
            .line_height_in_pixels(window.rem_size());
        let point =
            |row, column| editor::DisplayPoint::new(editor::display_map::DisplayRow(row), column);
        let plain_x = snapshot.x_for_display_point(point(1, 7), &details);
        let scaled_x = snapshot.x_for_display_point(point(0, 7), &details);
        assert!(
            (scaled_x - plain_x * 1.5).abs() < gpui::px(0.1),
            "scaled text has unscaled movement geometry"
        );
        let pixels = editor
            .display_to_pixel_point(point(1, 0), &snapshot, window, cx)
            .unwrap();
        assert!(
            (pixels.y - base_height * 2.0).abs() < gpui::px(0.1),
            "pixel lookup ignores the preceding styled row"
        );
    });
}

#[gpui::test]
async fn test_invalid_line_style_preserves_valid_geometry_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇheading\nbody");
    cx.update_editor(|editor, _, cx| {
        let buffer = editor.buffer().read(cx).snapshot(cx);
        let ranges =
            vec![buffer.anchor_before(Point::new(0, 0))..buffer.anchor_after(Point::new(0, 7))];
        let key = HighlightKey::MarkdownLivePreview(usize::MAX);
        let valid = editor::display_map::LineStyle {
            font_scale: 1.5,
            line_height: 2.0,
        };
        editor.style_lines(key, ranges.clone(), valid, cx);
        for value in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            for style in [
                editor::display_map::LineStyle {
                    font_scale: value,
                    ..valid
                },
                editor::display_map::LineStyle {
                    line_height: value,
                    ..valid
                },
            ] {
                editor.style_lines(key, ranges.clone(), style, cx);
                let display = editor.display_snapshot(cx);
                assert_eq!(
                    display.line_style_for_row(editor::display_map::DisplayRow(0)),
                    Some(valid)
                );
                assert_eq!(display.visual_y_for_row(1.0), 2.0);
            }
        }
    });
}

#[gpui::test]
async fn test_line_style_scroll_distance_contract(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(&format!("ˇheading\n{}", "body\n".repeat(100)));
    cx.update_editor(|editor, _, cx| {
        let buffer = editor.buffer().read(cx).snapshot(cx);
        editor.style_lines(
            HighlightKey::MarkdownLivePreview(usize::MAX),
            vec![buffer.anchor_before(Point::new(0, 0))..buffer.anchor_after(Point::new(0, 7))],
            editor::display_map::LineStyle {
                font_scale: 1.5,
                line_height: 2.0,
            },
            cx,
        );
    });
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        editor.set_scroll_position(gpui::point(0.0, 0.0), window, cx);
        editor.scroll_screen(&editor::scroll::ScrollAmount::Line(1.0), window, cx);
        assert!((editor.scroll_position(cx).y - 0.5).abs() < 0.001);
        editor.scroll_screen(&editor::scroll::ScrollAmount::Line(-1.0), window, cx);
        assert!(editor.scroll_position(cx).y.abs() < 0.001);
    });
}

/// Live preview's text decorations all hang off `HighlightKey::MarkdownLivePreview`,
/// keyed per decoration kind. Highlights written under one key must not be
/// disturbed when another key is cleared, or disabling one decoration would
/// wipe the others.
#[gpui::test]
async fn test_highlight_key_namespaces_are_independent(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇone **bold** and *italic* and ~~struck~~ here\n");
    cx.executor().run_until_parked();

    let highlighted = |cx: &mut EditorTestContext, key: usize| {
        cx.update_editor(|editor, _, cx| {
            editor
                .text_highlights(HighlightKey::MarkdownLivePreview(key), cx)
                .map_or(0, |(_, ranges)| ranges.len())
        })
    };

    assert!(highlighted(&mut cx, BOLD) > 0);
    assert!(highlighted(&mut cx, ITALIC) > 0);

    cx.update_editor(|editor, _, cx| {
        editor.clear_highlights(HighlightKey::MarkdownLivePreview(BOLD), cx);
    });

    assert_eq!(highlighted(&mut cx, BOLD), 0);
    assert!(
        highlighted(&mut cx, ITALIC) > 0,
        "clearing one highlight key dropped another key's ranges"
    );
}

/// Math markers come from the `latex_block` node that tree-sitter-md's inline
/// grammar only emits when it was generated with its latex extension enabled.
/// An upstream bump to a build of the grammar without that extension would
/// silently turn all math back into plain text; this fails instead.
#[gpui::test]
async fn test_markdown_inline_grammar_emits_latex_block(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇsome $E = mc^2$ math\n");
    cx.executor().run_until_parked();
    pretty_assertions::assert_eq!(cx.display_text(), "some ⋯ math\n");
}

/// A block widget's click-to-reveal defers to buttons rendered inside it by
/// checking `window.default_prevented()`, which `ButtonLike` sets on left mouse
/// down. If upstream stopped setting it, pressing a rendered code block's copy
/// button would tear the widget down mid-click and reveal source instead of
/// copying.
#[gpui::test]
fn test_buttons_prevent_default_on_mouse_down(cx: &mut TestAppContext) {
    init_test(cx);

    struct ButtonInsideWidget(Rc<Cell<Option<bool>>>);

    impl Render for ButtonInsideWidget {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let prevented = self.0.clone();
            div()
                .size_full()
                .on_mouse_down(MouseButton::Left, move |_, window, _| {
                    prevented.set(Some(window.default_prevented()));
                })
                .child(
                    div().debug_selector(|| "BUTTON".into()).child(
                        ui::Button::new("copy", "Copy")
                            .full_width()
                            .on_click(|_, _, _| {}),
                    ),
                )
        }
    }

    let prevented = Rc::new(Cell::new(None));
    let (_view, cx) = cx.add_window_view({
        let prevented = prevented.clone();
        move |_window, _cx| ButtonInsideWidget(prevented)
    });
    cx.run_until_parked();

    let bounds = cx
        .debug_bounds("BUTTON")
        .expect("the button should have been laid out");
    cx.simulate_event(MouseDownEvent {
        position: bounds.center(),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });

    pretty_assertions::assert_eq!(
        prevented.get(),
        Some(true),
        "a button no longer prevents the default mouse-down action, so a block \
         widget's click-to-reveal will fire on button presses"
    );
}

/// The whole reason local images do not use `ImageSource::Resource`: gpui's
/// app-level asset cache is keyed on the path alone and has no eviction, so a
/// file rewritten in place — re-cropping a screenshot over its own name — keeps
/// serving the bitmap decoded on first render for the life of the process, and
/// reopening the document cannot help because that cache outlives the document.
///
/// This pins the whole chain: that the staleness is real, that live preview
/// therefore routes local files through a cache it owns, and that evicting the
/// rewritten path from it is what brings the new bitmap back.
// The probe below wraps the resolved `ImageSource`, and `ImageSource::Custom`
// holds an `Arc<dyn Fn>` with no `Send`/`Sync` bound, so any wrapper of one
// trips this lint by construction.
#[allow(clippy::arc_with_non_send_sync)]
async fn image_sizes_across_eviction(
    cx: &mut TestAppContext,
    destination: &str,
    base_directory: &std::path::Path,
    image_path: &std::path::Path,
    evict_path: &std::path::Path,
) -> [Option<(i32, i32)>; 3] {
    let write_image = |width: u32, height: u32| {
        image::save_buffer(
            image_path,
            &vec![0xff; (width * height * 4) as usize],
            width,
            height,
            image::ColorType::Rgba8,
        )
        .expect("failed to write the test image");
    };
    write_image(4, 2);

    let image_cache = cx.update(RetainAllImageCache::new);
    let source = resolve_image_source(destination, Some(base_directory), &image_cache)
        .expect("an existing image file should resolve");
    assert!(
        matches!(source, ImageSource::Custom(_)),
        "a local image resolved to an app-level asset source, which cannot be \
         evicted when the file changes on disk"
    );

    // Record what each draw actually decoded, by wrapping the resolved source.
    let drawn = Arc::new(Mutex::new(None));
    let probe = ImageSource::Custom(Arc::new({
        let drawn = drawn.clone();
        move |window, cx| {
            let ImageSource::Custom(load) = &source else {
                unreachable!("checked above");
            };
            let loaded = load(window, cx);
            if let Some(Ok(image)) = &loaded {
                let size = image.size(0);
                *drawn.lock().unwrap() = Some((size.width.0, size.height.0));
            }
            loaded
        }
    }));

    struct ImageProbe(ImageSource);
    impl Render for ImageProbe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            gpui::img(self.0.clone())
        }
    }

    let (view, mut cx) = cx.add_window_view(|_window, _cx| ImageProbe(probe));
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.draw(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(200.), gpui::px(200.)),
            |_window, _cx| view.clone().into_any_element(),
        );
        cx.run_until_parked();
    };

    draw(&mut cx);
    draw(&mut cx);
    let initial = *drawn.lock().unwrap();

    write_image(8, 3);
    draw(&mut cx);
    let after_rewrite = *drawn.lock().unwrap();

    cx.update(|window, cx| {
        image_cache.update(cx, |image_cache, cx| {
            image_cache.remove(&Resource::Path(Arc::from(evict_path)), window, cx);
        });
    });
    draw(&mut cx);
    draw(&mut cx);
    let after_eviction = *drawn.lock().unwrap();

    [initial, after_rewrite, after_eviction]
}

#[gpui::test]
async fn test_rewriting_an_image_in_place_reloads_it(cx: &mut TestAppContext) {
    init_test(cx);

    let directory = tempfile::tempdir().expect("failed to create a temp dir");
    let path = directory.path().join("screenshot.png");
    // What the fs-change handler would evict: the file's real, canonical path.
    let evict_path = std::fs::canonicalize(directory.path())
        .expect("temp dir should canonicalize")
        .join("screenshot.png");

    let [initial, after_rewrite, after_eviction] =
        image_sizes_across_eviction(cx, "screenshot.png", directory.path(), &path, &evict_path)
            .await;

    pretty_assertions::assert_eq!(initial, Some((4, 2)), "the image never finished loading");
    pretty_assertions::assert_eq!(
        after_rewrite,
        Some((4, 2)),
        "an image cache that reloads on its own would make the eviction below \
         dead code"
    );
    pretty_assertions::assert_eq!(
        after_eviction,
        Some((8, 3)),
        "evicting the rewritten path did not bring back the new bitmap, so a \
         re-cropped screenshot still renders at its old size"
    );
}

/// A vault that keeps its images in a folder beside its notes spells every
/// reference `../images/x.png`. Joining that onto the note's directory keeps the
/// `..` literally, while the worktree reports the file under its collapsed path
/// — so unless both sides canonicalize, the two hash differently and eviction
/// silently matches nothing. That layout is ordinary, not exotic: this pins it.
#[gpui::test]
async fn test_image_reference_climbing_out_of_its_folder_reloads(cx: &mut TestAppContext) {
    init_test(cx);

    let vault = tempfile::tempdir().expect("failed to create a temp dir");
    let notes = vault.path().join("lectures");
    let images = vault.path().join("images");
    std::fs::create_dir_all(&notes).expect("failed to create the notes dir");
    std::fs::create_dir_all(&images).expect("failed to create the images dir");
    let path = images.join("screenshot.png");
    // The worktree reports a changed file by its collapsed path, never with `..`.
    let evict_path = std::fs::canonicalize(&images)
        .expect("images dir should canonicalize")
        .join("screenshot.png");

    let [initial, after_rewrite, after_eviction] =
        image_sizes_across_eviction(cx, "../images/screenshot.png", &notes, &path, &evict_path)
            .await;

    pretty_assertions::assert_eq!(initial, Some((4, 2)), "the image never finished loading");
    pretty_assertions::assert_eq!(after_rewrite, Some((4, 2)), "the cache reloaded unprompted");
    pretty_assertions::assert_eq!(
        after_eviction,
        Some((8, 3)),
        "a `../images/x.png` reference did not pick up the rewritten file, so \
         re-cropping a screenshot still needs the document reopened"
    );
}

/// Remote images keep going through gpui's shared asset cache: nothing on disk
/// changes under them, so the eviction path has nothing to do for them.
#[gpui::test]
fn test_remote_images_still_use_the_shared_asset_cache(cx: &mut TestAppContext) {
    let image_cache = cx.update(RetainAllImageCache::new);
    let source = resolve_image_source("https://example.com/a.png", None, &image_cache)
        .expect("an http destination should resolve");
    assert!(matches!(source, ImageSource::Resource(Resource::Uri(_))));
}

/// The image widget draws its selection border, its `</>` button and its resize
/// handle on a container that is supposed to hug the image exactly. gpui's
/// `div()` defaults to `display: block` (`Style::default`), and a block box with
/// `width: auto` fills its containing block — so that container stretches to its
/// own `max_w` cap and the border floats out to the right of any image narrower
/// than the cap. Wrapping it in a flex parent makes it shrink-wrap instead.
///
/// Both halves are pinned here: an upstream change that made `div()` shrink-wrap
/// by default, or that stopped flex items sizing to content, would silently move
/// the border off the image again.
#[gpui::test]
async fn test_a_block_child_fills_its_parent_but_a_flex_child_hugs(cx: &mut TestAppContext) {
    init_test(cx);

    const PARENT: gpui::Pixels = gpui::px(400.);
    const CHILD: gpui::Pixels = gpui::px(80.);

    struct Frames;
    impl Render for Frames {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(PARENT)
                // A block parent: the bordered child fills the whole width.
                .child(
                    div()
                        .debug_selector(|| "BLOCK-PARENT".into())
                        .child(div().w(CHILD).h(gpui::px(20.))),
                )
                // A flex parent: the same bordered child hugs its content.
                .child(
                    div().flex().child(
                        div()
                            .debug_selector(|| "FLEX-PARENT".into())
                            .child(div().w(CHILD).h(gpui::px(20.))),
                    ),
                )
        }
    }

    let (view, cx) = cx.add_window_view(|_window, _cx| Frames);
    cx.run_until_parked();
    cx.draw(
        gpui::point(gpui::px(0.), gpui::px(0.)),
        gpui::size(gpui::px(600.), gpui::px(200.)),
        |_window, _cx| view.clone().into_any_element(),
    );
    cx.run_until_parked();

    let in_block = cx
        .debug_bounds("BLOCK-PARENT")
        .expect("the block-parented frame should have been laid out");
    let in_flex = cx
        .debug_bounds("FLEX-PARENT")
        .expect("the flex-parented frame should have been laid out");

    pretty_assertions::assert_eq!(
        in_block.size.width,
        PARENT,
        "a block child no longer fills its parent, so the image widget's container \
         may not need a flex parent to hug the image any more"
    );
    pretty_assertions::assert_eq!(
        in_flex.size.width,
        CHILD,
        "a flex child no longer hugs its content, so the image widget's selection \
         border will float out to the right of the image"
    );
}

/// The image widget puts an explicit `|width` on the `img` element itself as an
/// absolute length and lets the bordered container shrink-wrap it. That relies
/// on gpui's `img` deriving its height from an absolute width via the file's
/// aspect ratio — including widths *larger* than the file's natural size, the
/// shape an in-place crop leaves behind. The tempting alternative — size the
/// container and give the image `w_full()` — is broken: a fraction width with
/// auto height makes `img` fall back to the file's natural pixel height, so
/// the container sizes to that while the image itself lays out aspect-scaled,
/// painting everything past the natural height over the lines below the block.
#[gpui::test]
fn test_an_absolute_width_image_keeps_its_aspect_ratio(cx: &mut TestAppContext) {
    init_test(cx);

    // Natural size deliberately smaller than the displayed width.
    const NATURAL_WIDTH: u32 = 200;
    const NATURAL_HEIGHT: u32 = 100;
    const DISPLAY_WIDTH: gpui::Pixels = gpui::px(800.);
    const BORDER: gpui::Pixels = gpui::px(2.);

    struct Widget(Arc<gpui::RenderImage>);
    impl Render for Widget {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().w(gpui::px(1000.)).child(
                div().flex().max_w(gpui::px(1000.)).child(
                    div()
                        .debug_selector(|| "IMAGE-CONTAINER".into())
                        .border_2()
                        .child(
                            gpui::img(ImageSource::Render(self.0.clone()))
                                .id("contract-img")
                                .debug_selector(|| "IMAGE".into())
                                .max_w_full()
                                .rounded_sm()
                                .w(DISPLAY_WIDTH),
                        ),
                ),
            )
        }
    }

    let image = Arc::new(gpui::RenderImage::new([image::Frame::new(
        image::ImageBuffer::from_pixel(NATURAL_WIDTH, NATURAL_HEIGHT, image::Rgba([0, 0, 0, 255])),
    )]));
    let (view, cx) = cx.add_window_view(|_window, _cx| Widget(image));
    cx.run_until_parked();
    cx.draw(
        gpui::point(gpui::px(0.), gpui::px(0.)),
        gpui::size(gpui::px(1200.), gpui::px(900.)),
        |_window, _cx| view.clone().into_any_element(),
    );
    cx.run_until_parked();

    let image_bounds = cx
        .debug_bounds("IMAGE")
        .expect("the image should have been laid out");
    let container_bounds = cx
        .debug_bounds("IMAGE-CONTAINER")
        .expect("the bordered container should have been laid out");

    let expected_height = DISPLAY_WIDTH * (NATURAL_HEIGHT as f32 / NATURAL_WIDTH as f32);
    pretty_assertions::assert_eq!(
        image_bounds.size,
        gpui::size(DISPLAY_WIDTH, expected_height),
        "an image with an absolute width no longer lays out at its aspect-scaled \
         height, so explicit `|width` sizes will render distorted or misplaced"
    );
    pretty_assertions::assert_eq!(
        container_bounds.size,
        gpui::size(DISPLAY_WIDTH + BORDER * 2., expected_height + BORDER * 2.),
        "the bordered container no longer hugs the aspect-scaled image, so an \
         image widened past its file's natural size will paint over the lines \
         below its block"
    );
}
#[gpui::test]
async fn test_heading_on_first_buffer_row(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // A heading on row 0 uses native line typography rather than a replacement block.
    cx.set_state(indoc::indoc! {"
        # Suzuri

        bodyˇ
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);
    assert_eq!(cx.display_text(), "Suzuri\n\nbody\n");

    // Deleting a leading empty line from the heading's start (where the
    // cursor lands when the rendered heading is clicked) must merge the
    // empty line away, not eat the heading: the editor's own backspace
    // computes its range through the display map, whose movement clips
    // through replace blocks.
    cx.set_state(indoc::indoc! {"

        ˇ# Suzuri

        body
    "});
    cx.executor().run_until_parked();
    cx.dispatch_action(editor::actions::Backspace);
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), "# Suzuri\n\nbody\n");
    assert_eq!(applied_block_count(&mut cx), 0);

    cx.update_editor(|editor, window, cx| {
        editor.move_down(&Default::default(), window, cx);
        editor.move_down(&Default::default(), window, cx);
    });
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);

    // Forward-delete from the empty first line, heading still rendered:
    // this deleted the newline plus the heading's whole replaced range
    // before deletions bordering a block were taken over by the addon.
    cx.set_state(indoc::indoc! {"
        ˇ
        # Suzuri

        body
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 0);
    cx.dispatch_action(editor::actions::Delete);
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), "# Suzuri\n\nbody\n");
}

#[gpui::test]
async fn test_click_on_widget_text_reveals_at_that_character(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        > Suzuri

        bodyˇ
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    // What `on_source_click` runs when the click lands on a generic rendered
    // markdown widget's text: the source reveals with the cursor at the
    // clicked character.
    let range = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Markdown => Some(block.range.clone()),
                _ => None,
            })
            .expect("markdown block")
    });
    let weak = cx.editor.downgrade();
    let handled =
        cx.update(|window, cx| reveal_at_source_index(&weak, &range, "> Su".len(), 0, window, cx));
    assert!(handled);
    cx.executor().run_until_parked();

    assert_eq!(applied_block_count(&mut cx), 0, "source should reveal");
    let head = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor
            .selections
            .newest_anchor()
            .head()
            .to_offset(&snapshot)
            .0
    });
    assert_eq!(head, "> Su".len(), "cursor lands on the clicked character");

    // An index past the block (the widget's mini-document carries appended
    // reference definitions) clamps to the block's end.
    let handled =
        cx.update(|window, cx| reveal_at_source_index(&weak, &range, 10_000, 0, window, cx));
    assert!(handled);
    cx.executor().run_until_parked();
    let head = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor
            .selections
            .newest_anchor()
            .head()
            .to_offset(&snapshot)
            .0
    });
    assert_eq!(head, "> Suzuri".len());
}

/// `register_editor` attaches to every full editor, and the git panel and
/// project diff open non-singleton multibuffers — the shape built here. There
/// the addon must be completely inert (no concealments, blocks, or highlights)
/// so a diff of markdown files reads as plain source, and its editing actions
/// must pass through to the editor's own untouched.
///
/// `extract_markers` bails at `as_singleton()`, which is what makes this hold;
/// this pins that, since a future change reaching for the first excerpt's
/// buffer instead would decorate multibuffer rows using excerpt-relative
/// offsets.
#[gpui::test]
async fn test_multibuffer_excerpts_stay_plain_source(cx: &mut TestAppContext) {
    init_test(cx);
    let mut cx = EditorTestContext::new_multibuffer(
        cx,
        [
            "«# One\n\nsome **bold** and *italic* text\n»",
            "«# Two\n\n- [ ] task item\n»",
        ],
    );
    let markdown = language::markdown_lang();
    cx.update_multibuffer(|multibuffer, cx| {
        for buffer in multibuffer.all_buffers() {
            buffer.update(cx, |buffer, cx| {
                buffer.set_language(Some(markdown.clone()), cx)
            });
        }
    });
    cx.executor().run_until_parked();

    // The addon is attached (`applied_block_count` would panic otherwise),
    // but with markdown excerpts on both sides it decorates nothing.
    assert_eq!(
        applied_block_count(&mut cx),
        0,
        "a diff multibuffer must not render preview blocks"
    );
    let display = cx.display_text();
    assert!(
        display.contains("# One") && display.contains("**bold**"),
        "syntax markers must stay visible in a diff multibuffer: {display:?}"
    );
    for key in [BOLD, ITALIC] {
        let highlights = cx.update_editor(|editor, _, cx| {
            editor
                .text_highlights(HighlightKey::MarkdownLivePreview(key), cx)
                .map_or(0, |(_, ranges)| ranges.len())
        });
        assert_eq!(highlights, 0, "no emphasis styling in a diff multibuffer");
    }

    // The addon's Backspace handler must propagate to the editor's own.
    let before = cx.buffer_text();
    cx.update_editor(|editor, window, cx| {
        editor.move_to_end(&Default::default(), window, cx);
    });
    cx.dispatch_action(editor::actions::Backspace);
    cx.executor().run_until_parked();
    assert_eq!(
        cx.buffer_text().len(),
        before.len() - 1,
        "backspace must edit normally in a diff multibuffer"
    );
}

/// An expanded diff hunk splices the deleted rows into the multibuffer's
/// coordinate space, so the buffer byte offsets extraction anchors with stop
/// addressing multibuffer positions: every decoration below the hunk lands
/// shifted by the deleted text's length. The damage is not cosmetic — without
/// the guard this fixture rendered as
///
/// ```text
/// # tle
/// ome **bold** text
/// ```
///
/// with both title rows gone and a character eaten off the body, because the
/// heading block replaced the wrong rows and concealments hid the wrong spans.
/// The preview therefore retreats to plain source while any hunk is expanded,
/// and returns when they collapse.
#[gpui::test]
async fn test_expanded_diff_hunks_reveal_plain_source(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {"
        # Title

        some **bold** textˇ
    "});
    cx.executor().run_until_parked();
    assert_eq!(
        applied_block_count(&mut cx),
        0,
        "heading uses native line typography"
    );
    assert!(cx.display_text().contains("some bold text"));

    cx.set_head_text(indoc::indoc! {"
        # Old Title

        some **bold** text
    "});
    cx.executor().run_until_parked();
    cx.dispatch_action(editor::actions::ExpandAllDiffHunks);
    cx.executor().run_until_parked();

    assert_eq!(
        applied_block_count(&mut cx),
        0,
        "an expanded hunk must drop the preview to plain source"
    );
    let display = cx.display_text();
    assert!(
        display.contains("# Old Title"),
        "the deleted rows show: {display:?}"
    );
    assert!(
        display.contains("# Title") && display.contains("**bold**"),
        "current source shows unconcealed: {display:?}"
    );

    cx.dispatch_action(editor::actions::CollapseAllDiffHunks);
    cx.executor().run_until_parked();
    assert_eq!(
        applied_block_count(&mut cx),
        0,
        "collapsing the hunks restores native heading typography"
    );
    assert!(cx.display_text().contains("some bold text"));
}

/// The image drag follows the pointer across the whole document, which only
/// works because gpui delivers `on_drag_move` to every painted listener of the
/// dragged type, not just those under the pointer. If upstream started gating
/// it on the element's bounds, dragging an image would stop tracking the moment
/// the pointer left the image itself.
#[gpui::test]
fn test_drag_move_fires_outside_the_element(cx: &mut TestAppContext) {
    init_test(cx);

    struct Dragged;

    struct DragSource(Rc<Cell<usize>>);

    impl Render for DragSource {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let moves = self.0.clone();
            div().size_full().child(
                div()
                    .id("source")
                    .debug_selector(|| "SOURCE".into())
                    .w(gpui::px(20.))
                    .h(gpui::px(20.))
                    .on_drag(Dragged, |_, _, _, cx| cx.new(|_| EmptyDragPreview))
                    .on_drag_move::<Dragged>(move |_, _, _| {
                        moves.set(moves.get() + 1);
                    }),
            )
        }
    }

    let moves = Rc::new(Cell::new(0));
    let (_view, cx) = cx.add_window_view({
        let moves = moves.clone();
        move |_window, _cx| DragSource(moves)
    });
    cx.run_until_parked();

    let bounds = cx
        .debug_bounds("SOURCE")
        .expect("the drag source should have been laid out");
    cx.simulate_event(MouseDownEvent {
        position: bounds.center(),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    // Past the drag threshold, but still over the source, so the drag starts.
    cx.simulate_event(gpui::MouseMoveEvent {
        position: bounds.center() + gpui::point(gpui::px(8.), gpui::px(0.)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    cx.run_until_parked();

    let moves_before = moves.get();
    cx.simulate_event(gpui::MouseMoveEvent {
        position: bounds.center() + gpui::point(gpui::px(300.), gpui::px(300.)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });

    assert!(
        moves.get() > moves_before,
        "gpui stopped delivering `on_drag_move` for pointer moves outside the \
         dragged element, so an image drag can no longer track the pointer"
    );
}

#[gpui::test]
async fn test_narrow_table_columns_take_content_width(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | R | School | E |
        | --- | --- | --- |
        | 1 | Duke | 4.5 |
    "});
    cx.executor().run_until_parked();

    let window_width = cx.update_editor(|_, window, _| window.bounds().size.width);
    let mut total = gpui::px(0.);
    for column in 0..3 {
        let bounds = cx
            .cx
            .debug_bounds(format!("mdlp-cell-h-{column}").leak())
            .expect("header cell rendered");
        assert!(
            bounds.size.width < gpui::px(120.),
            "short column {column} should hug its content, got {:?}",
            bounds.size.width
        );
        total += bounds.size.width;
    }
    assert!(
        total < window_width / 2.,
        "a small table should not stretch across the editor: {total:?} of {window_width:?}"
    );
}

#[gpui::test]
async fn test_table_columns_fit_their_widest_cell(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // A large buffer font is the case a fixed per-character estimate gets
    // wrong: at the default size a stale guess still happens to be wide
    // enough.
    cx.cx.update(|_, cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content.theme.buffer_font_size = Some(22.0.into());
            });
        });
    });
    cx.set_state(indoc::indoc! {"
        ˇplain line

        | Outlook | Humidity | Windy |
        | --- | --- | --- |
        | overcast | normal | FALSE |
    "});
    cx.executor().run_until_parked();

    // Column widths are budgeted per character, so they have to use the
    // buffer font's advance: any narrower estimate wraps the widest cell.
    let advance = cx.update_editor(|_, window, cx| {
        let settings = theme_settings::ThemeSettings::get_global(cx);
        let font_id = window.text_system().resolve_font(&settings.buffer_font);
        window
            .text_system()
            .ch_advance(font_id, settings.buffer_font_size(cx))
            .expect("buffer font has a '0' glyph")
    });

    for (column, widest) in [(0, "overcast"), (1, "Humidity"), (2, "FALSE")] {
        let bounds = cx
            .cx
            .debug_bounds(format!("mdlp-cell-h-{column}").leak())
            .expect("header cell rendered");
        assert!(
            bounds.size.width >= advance * widest.chars().count() as f32,
            "column {column} must fit {widest:?} without wrapping, got {:?}",
            bounds.size.width
        );
    }
}

#[gpui::test]
async fn test_wide_table_scrolls_horizontally_in_place(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // Underscores, not hyphens: a line can break after a hyphen, and columns
    // that can wrap shrink to fit instead of scrolling.
    let long = "a_fairly_long_piece_of_cell_content_that_goes_on_and_on_for_a_while";
    let header: String = (0..7).map(|i| format!("| Column {i} ")).collect::<String>() + "|";
    let separator = "| --- ".repeat(7) + "|";
    let row: String = (0..7).map(|_| format!("| {long} ")).collect::<String>() + "|";
    cx.set_state(&format!("ˇplain line\n\n{header}\n{separator}\n{row}\n"));
    cx.executor().run_until_parked();

    let window_width = cx.update_editor(|_, window, _| window.bounds().size.width);
    let container = cx
        .cx
        .debug_bounds("mdlp-table-scroll")
        .expect("scroll container rendered");
    assert!(
        container.right() <= window_width,
        "the scroll container must stay within the window: {container:?}"
    );
    let last_cell = cx
        .cx
        .debug_bounds("mdlp-cell-h-6")
        .expect("last header cell rendered");
    assert!(
        last_cell.right() > window_width,
        "the grid content should overflow the window before scrolling: {last_cell:?}"
    );

    // Wheel over the table scrolls the grid in place instead of the editor.
    cx.cx.simulate_mouse_move(
        container.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();
    cx.cx.simulate_event(gpui::ScrollEvent {
        position: container.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(-600.), gpui::px(0.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.executor().run_until_parked();
    cx.update_editor(|_, _, cx| cx.notify());
    cx.executor().run_until_parked();

    let editor_scroll = cx.update_editor(|editor, _, cx| editor.scroll_position(cx));
    assert_eq!(
        editor_scroll.x, 0.0,
        "the table consumes the horizontal wheel; the editor must not scroll"
    );
    let first_cell = cx
        .cx
        .debug_bounds("mdlp-cell-h-0")
        .expect("first header cell rendered");
    assert!(
        first_cell.origin.x < container.origin.x,
        "the grid should have scrolled left: {first_cell:?} vs {container:?}"
    );
}

#[gpui::test]
async fn test_table_wider_than_the_editor_wraps_every_column(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.cx
        .simulate_resize(gpui::size(gpui::px(900.), gpui::px(1080.)));
    // The table from #177: two columns just under the natural width cap and
    // one over it, which used to be the only one that wrapped.
    cx.set_state(indoc::indoc! {r"
        ˇplain line

        | xxxxxxxx | xxxxxxx | xxxxxxx |
        | --- | --- | --- |
        | **xxxxxxxxxxxx xxxxxxxxx xxxxxxxxxxxx xxxxxxxxx** | ssssssssssssss sssssssssssssss ssssssssssssssssss. | xxxxxxxxx xxxxxxxxxx xxxxxxxxxx xxxxxxxxxxxxxxx (  $\delta_{\text{xxx}}$ xx xxxx par $y_{\text{xxx}}$) xxxxxxxxxx xxxxxxxxx xxxxxxxxxxxxxs. |
        | **ssssssssss xxxxxxxxxx yyyyyyyyy yyyyyy yyyyyyy** | ssssss xxxxxxxxxxx  cxxxxxxxx  xxxxxxxxxxxx. | xxxxxxxxxx s *xxxxxx* xxx  xxx xxxx xxxxxxxx  xxxx  xx  xxxxxxx  *xxxxx* (xxxxx de $\delta_{\text{xxxxx}}$ xx xxxxxxxxxx xxx $k_{\text{xxxxx}}$) xxxx xxxxxx xxxxxx xxxxx xx xxxxxx. |
    "});
    cx.executor().run_until_parked();

    let (window_width, advance) = cx.update_editor(|_, window, cx| {
        let settings = theme_settings::ThemeSettings::get_global(cx);
        let font_id = window.text_system().resolve_font(&settings.buffer_font);
        let advance = window
            .text_system()
            .ch_advance(font_id, settings.buffer_font_size(cx))
            .expect("buffer font has a '0' glyph");
        (window.bounds().size.width, advance)
    });
    let natural_characters = 50. + 51. + 60.;
    assert!(
        advance * natural_characters > window_width,
        "the table must be wider than the window at its natural widths for this test to mean \
         anything: {:?} vs {window_width:?}",
        advance * natural_characters
    );

    let bounds = |cx: &mut EditorTestContext, selector: &'static str| {
        cx.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} rendered"))
    };
    let container = bounds(&mut cx, "mdlp-table-scroll");
    let last_header = bounds(&mut cx, "mdlp-cell-h-2");
    assert!(
        last_header.right() <= container.right(),
        "the columns must shrink to fit instead of overflowing: {last_header:?} in {container:?}"
    );
    assert!(
        container.right() <= window_width,
        "the table must stay within the window: {container:?}"
    );

    // The leading columns are the ones that used to keep their full width.
    for (selector, characters) in [("mdlp-cell-0-0", 50.), ("mdlp-cell-0-1", 51.)] {
        let cell = bounds(&mut cx, selector);
        assert!(
            cell.size.width < advance * characters,
            "{selector} must be too narrow for its content on one line, so it wraps: {:?} vs {:?}",
            cell.size.width,
            advance * characters
        );
    }
    let first = bounds(&mut cx, "mdlp-cell-0-0").size.width;
    let last = bounds(&mut cx, "mdlp-cell-0-2").size.width;
    assert!(
        last > first,
        "the column holding the most text gets the most width: {last:?} vs {first:?}"
    );

    // The fit follows the editor's width while the table is on screen.
    cx.cx
        .simulate_resize(gpui::size(gpui::px(1920.), gpui::px(1080.)));
    cx.executor().run_until_parked();
    for (selector, characters) in [("mdlp-cell-0-0", 50.), ("mdlp-cell-0-1", 51.)] {
        let cell = bounds(&mut cx, selector);
        assert!(
            cell.size.width >= advance * characters,
            "{selector} returns to its natural width once the table fits: {:?}",
            cell.size.width
        );
    }

    cx.cx
        .simulate_resize(gpui::size(gpui::px(760.), gpui::px(1080.)));
    cx.executor().run_until_parked();
    let container = bounds(&mut cx, "mdlp-table-scroll");
    let last_header = bounds(&mut cx, "mdlp-cell-h-2");
    assert!(
        last_header.right() <= container.right() && container.right() <= gpui::px(760.),
        "the columns shrink again when the editor narrows: {last_header:?} in {container:?}"
    );
}

#[test]
fn test_longest_unbreakable_run() {
    assert_eq!(longest_unbreakable_run("a few short words"), 5);
    assert_eq!(longest_unbreakable_run(""), 0);
    assert_eq!(
        longest_unbreakable_run("snake_case_identifier stays whole"),
        21
    );
    // Text without spaces still wraps, between characters, so it must not
    // count as one long word.
    assert!(longest_unbreakable_run("研究写作环境的表格列宽应当自动适应编辑器的宽度") <= 2);
}

#[test]
fn test_fit_table_column_widths() {
    let column = |natural: f32, minimum: f32, length: f32| TableColumnMetrics {
        natural,
        minimum,
        length,
    };
    let column_width = |characters: f32| gpui::px(characters * 10.);
    let total = |widths: &[gpui::Pixels]| {
        widths
            .iter()
            .fold(gpui::px(0.), |total, width| total + *width)
    };
    let metrics = [
        column(50., 12., 50.),
        column(8., 8., 8.),
        column(60., 15., 180.),
    ];

    assert_eq!(
        fit_table_column_widths(&metrics, gpui::px(1180.), column_width),
        [gpui::px(500.), gpui::px(80.), gpui::px(600.)],
        "a table that fits keeps its natural widths"
    );

    let fitted = fit_table_column_widths(&metrics, gpui::px(700.), column_width);
    assert!(
        total(&fitted) <= gpui::px(700.) && total(&fitted) > gpui::px(697.),
        "a table that does not fit fills the available width: {fitted:?}"
    );
    assert_eq!(fitted[1], gpui::px(80.), "a one-word column cannot shrink");
    assert!(
        fitted[0] > gpui::px(120.) && fitted[2] > gpui::px(150.),
        "no column drops below its longest word: {fitted:?}"
    );
    assert!(
        fitted[2] > fitted[0],
        "the column with more text gets more of the spare width: {fitted:?}"
    );

    // The long column's share alone would take it past its natural width, so
    // it stops there and the first column gets the rest.
    assert_eq!(
        fit_table_column_widths(&metrics, gpui::px(1100.), column_width),
        [gpui::px(420.), gpui::px(80.), gpui::px(600.)]
    );

    assert_eq!(
        fit_table_column_widths(&metrics, gpui::px(300.), column_width),
        [gpui::px(120.), gpui::px(80.), gpui::px(150.)],
        "when even the longest words do not fit, the table keeps them whole and overflows"
    );
}

#[gpui::test]
async fn test_vertical_wheel_over_wide_table_scrolls_the_document(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // Underscores, not hyphens: a line can break after a hyphen, and columns
    // that can wrap shrink to fit instead of scrolling.
    let long = "a_fairly_long_piece_of_cell_content_that_goes_on_and_on_for_a_while";
    let header: String = (0..7).map(|i| format!("| Column {i} ")).collect::<String>() + "|";
    let separator = "| --- ".repeat(7) + "|";
    let row: String = (0..7).map(|_| format!("| {long} ")).collect::<String>() + "|";
    let trailing = "more text\n\n".repeat(100);
    cx.set_state(&format!(
        "ˇplain line\n\n{header}\n{separator}\n{row}\n\n{trailing}"
    ));
    cx.executor().run_until_parked();

    let container = cx
        .cx
        .debug_bounds("mdlp-table-scroll")
        .expect("scroll container rendered");
    let first_cell_before = cx
        .cx
        .debug_bounds("mdlp-cell-h-0")
        .expect("first header cell rendered");

    // A plain wheel over the table is a vertical-only delta. It must scroll
    // the document, not get converted into horizontal table scrolling (#137).
    cx.cx.simulate_mouse_move(
        container.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.executor().run_until_parked();
    cx.cx.simulate_event(gpui::ScrollEvent {
        position: container.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-10.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.executor().run_until_parked();
    cx.update_editor(|_, _, cx| cx.notify());
    cx.executor().run_until_parked();

    let editor_scroll = cx.update_editor(|editor, _, cx| editor.scroll_position(cx));
    assert!(
        editor_scroll.y > 0.0,
        "the wheel should scroll the document: {editor_scroll:?}"
    );
    let first_cell_after = cx
        .cx
        .debug_bounds("mdlp-cell-h-0")
        .expect("first header cell rendered");
    let container_after = cx
        .cx
        .debug_bounds("mdlp-table-scroll")
        .expect("scroll container rendered");
    assert_eq!(
        first_cell_after.origin.x - container_after.origin.x,
        first_cell_before.origin.x - container.origin.x,
        "the table must not scroll sideways on a vertical wheel"
    );
}

#[gpui::test]
async fn test_link_label_wider_than_the_wrap_width_does_not_panic(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // A link's label stands in for its source as the placeholder's display
    // text, so a bare-URL label wider than the wrap width gives the wrapper
    // no word boundary to break at. It must break before the placeholder,
    // never inside it: a wrap row starting mid-placeholder trips the fold
    // map's offset assertion and takes the whole app down. Bounded wrapping
    // uses the 80-column preferred line length, which this label exceeds.
    cx.update_editor(|editor, _, cx| {
        editor.set_soft_wrap_mode(language::language_settings::SoftWrap::Bounded, cx)
    });
    let url =
        "https://www.example.com/students/support/policies/academic-integrity/and/conduct/overview";
    assert!(url.len() > 80 && url.len() < 128);
    cx.set_state(&format!(
        "ˇ\n\nPlease review [{url}]({url}) before class.\n"
    ));
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        editor.snapshot(window, cx);
    });
}

#[gpui::test]
async fn test_block_quote_adjacent_paragraph_audit(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for before in ["\n", "\n\n"] {
        for after in ["\n", "\n\n"] {
            cx.set_state(&format!("ˇPreceding paragraph.{before}> Quoted paragraph.\n>\n> — Attribution, [source](https://example.com){after}Following paragraph."));
            cx.executor().run_until_parked();
            let sources = cx.update_editor(|editor, _, cx| {
                let snapshot = editor.buffer().read(cx).snapshot(cx);
                extract_markers(editor, cx)
                    .unwrap()
                    .blocks
                    .iter()
                    .map(|block| {
                        snapshot
                            .text_for_range(
                                block.range.start.to_offset(&snapshot)
                                    ..block.range.end.to_offset(&snapshot),
                            )
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
            });
            assert_eq!(
                sources.len(),
                1,
                "before={before:?}, after={after:?}: {sources:?}"
            );
            assert!(sources[0].starts_with("> Quoted paragraph."), "{sources:?}");
            assert_eq!(
                applied_block_count(&mut cx),
                1,
                "before={before:?}, after={after:?}"
            );
            cx.set_state(&format!("Preceding paragraph.{before}> Quoted paragraph.\n>\n> — Attribution, [source](https://example.com){after}ˇFollowing paragraph."));
            cx.executor().run_until_parked();
            assert_eq!(
                applied_block_count(&mut cx),
                usize::from(after == "\n\n"),
                "following paragraph cursor: before={before:?}, after={after:?}"
            );
        }
    }
}

#[gpui::test]
async fn test_block_prose_uses_editor_typography(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.cx.update(|window, cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content.theme.ui_font_size = Some(12.0.into());
                content.theme.buffer_font_size = Some(21.0.into());
                content.theme.buffer_font_weight = Some(settings::FontWeightContent::SEMIBOLD);
                content.theme.buffer_line_height = Some(settings::BufferLineHeight::Custom(1.4));
            });
        });
        let style = block_markdown_style(window, cx);
        assert_eq!(style.base_text_style.font_size, gpui::px(21.0).into());
        assert_eq!(style.base_text_style.font_weight, FontWeight::SEMIBOLD);
        assert_eq!(style.base_text_style.line_height, gpui::relative(1.4));
        assert_eq!(style.paragraph_line_height, gpui::relative(1.4));
        assert_eq!(
            style.container_style.text.font_size,
            Some(gpui::px(21.0).into())
        );
        assert_eq!(
            style.container_style.text.line_height,
            Some(gpui::relative(1.4))
        );
    });
}

#[gpui::test]
async fn test_link_label_over_128_bytes_does_not_panic(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // The tab map tracks a chunk's characters in a `u128` bitmap, so a
    // placeholder whose display text exceeds 128 bytes overflows its byte
    // range arithmetic. The label must be cut down before it becomes the
    // placeholder's text.
    cx.update_editor(|editor, _, cx| {
        editor.set_soft_wrap_mode(language::language_settings::SoftWrap::EditorWidth, cx)
    });
    let url = format!(
        "https://www.example.com/{}",
        "students/support/policies/academic-integrity/".repeat(12)
    );
    cx.set_state(&format!(
        "ˇ\n\nPlease review [{url}]({url}) before class.\n"
    ));
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        editor.snapshot(window, cx);
    });
}

#[gpui::test]
async fn test_soft_wrapped_line_of_links_before_a_heading_does_not_panic(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    // Regression test for harrywang/suzuri#56: the reporter's file, verbatim.
    // Before a link placeholder has been measured, its label was wrapped as
    // plain characters, so a label containing spaces could be broken at one of
    // them. The heading's replace block then summarised the wrapped text at a
    // row boundary inside the placeholder, and the fold map's offset assertion
    // took the app down before a window was usable.
    cx.update_editor(|editor, _, cx| {
        editor.set_soft_wrap_mode(language::language_settings::SoftWrap::Bounded, cx)
    });
    cx.set_state(concat!(
        "- One-year house outlooks that are often mistaken for CMAs: ",
        "[Allianz Global Investors](https://www.allianzgi.com/en/insights/outlook-and-commentary/outlook-2026), ",
        "[Pictet](https://am.pictet.com/us/en/investment-views/multi-asset/2025/annual-outlook-for-2026), ",
        "[Nordea](https://www.nordea.com/en/news/setting-the-plan-for-your-financial-year-2026-get-insights-from-our-local-experts), ",
        "[Columbia Threadneedle](https://www.columbiathreadneedle.com/en/gb/intermediary/global-outlooks-2026/), ",
        "[Goldman Sachs AM](https://am.gs.com/en-us/advisors/insights/article/investment-outlook/public-markets-2026), ",
        "[Wellington](https://www.wellington.com/en/insights/2026-macro-outlook). ",
        "These carry views, not full return-volatility-correlation grids.\n",
        "\n",
        "### Access mode per publisher\n",
        "ˇ",
    ));
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        editor.snapshot(window, cx);
    });
}

#[gpui::test]
async fn test_fenced_code_block_nested_in_list_keeps_its_language(cx: &mut TestAppContext) {
    use markdown::parser::{CodeBlockKind, MarkdownEvent, MarkdownTag};

    let mut cx = markdown_test_context(cx).await;
    // Issue #147: the widget used to receive the fence with the list item's
    // four columns of indentation, which made it an indented code block of
    // its own, rendered as plain text with the fences showing.
    for (indent, fence) in [
        ("    ", "~~~"),
        ("    ", "```"),
        ("\t", "```"),
        ("  ", "~~~"),
    ] {
        cx.set_state(&format!(
            "ˇ- item\n\n{indent}{fence}bash\n{indent}echo hi\n{indent}{fence}\n\nAfter"
        ));
        cx.executor().run_until_parked();
        cx.update_editor(|editor, _, cx| {
            let addon = editor.addon::<LivePreviewAddon>().unwrap();
            let languages: Vec<_> = addon
                .markdown_blocks
                .values()
                .flat_map(|(_, markdown, _)| {
                    markdown
                        .read(cx)
                        .parsed_markdown()
                        .events
                        .iter()
                        .filter_map(|(_, event)| match event {
                            MarkdownEvent::Start(MarkdownTag::CodeBlock { kind, .. }) => {
                                Some(kind.clone())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            assert_eq!(
                languages,
                vec![CodeBlockKind::FencedLang("bash".into())],
                "{indent:?} {fence:?}"
            );
        });
    }

    // Every generic widget gets the same treatment: a quote nested in a list
    // item was likewise swallowed as an indented code block.
    cx.set_state("ˇ- item\n\n    > quoted\n\nAfter");
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, cx| {
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        let quotes = addon
            .markdown_blocks
            .values()
            .flat_map(|(_, markdown, _)| markdown.read(cx).parsed_markdown().events.iter())
            .filter(|(_, event)| matches!(event, MarkdownEvent::Start(MarkdownTag::BlockQuote(_))))
            .count();
        assert_eq!(quotes, 1);
    });

    // A click on the widget's text still lands on the clicked character,
    // past the indentation the widget no longer sees.
    cx.set_state("ˇ- item\n\n    ```bash\n    echo hi\n    ```\n\nAfter");
    cx.executor().run_until_parked();
    let (range, indent_columns) = cx.update_editor(|editor, _, cx| {
        extract_markers(editor, cx)
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockRenderKind::Markdown => Some((block.range.clone(), block.indent_columns)),
                _ => None,
            })
            .expect("code block")
    });
    assert_eq!(indent_columns, 4);
    let weak = cx.editor.downgrade();
    let clicked = "```bash\nec".len();
    assert!(cx.update(|window, cx| {
        reveal_at_source_index(&weak, &range, clicked, indent_columns, window, cx)
    }));
    cx.executor().run_until_parked();
    let head = cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor.selections.newest_anchor().head().to_point(&snapshot)
    });
    assert_eq!(head, Point::new(3, "    ec".len() as u32));
}

#[test]
fn test_dedent_block_source_round_trips_indices() {
    let original = "    ```bash\n  x\n\n\tdone\n    ```";
    let dedented = dedent_block_source(original, 4);
    assert_eq!(dedented, "```bash\nx\n\ndone\n```");
    for (index, character) in dedented.char_indices() {
        let mapped = index_before_dedent(original, 4, index);
        assert_eq!(
            original[mapped..].chars().next(),
            Some(character),
            "{index}"
        );
    }
    assert_eq!(dedent_block_source(original, 0), original);
}

#[gpui::test]
async fn test_quote_waits_for_parse_and_reuses_renderer(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("Before\n> ˇfirst\n>\n> last\n\nAfter");
    cx.executor().run_until_parked();
    cx.update_editor(|editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([Point::new(4, 0)..Point::new(4, 0)]);
        });
        apply_decorations(editor, cx);
        let addon = editor.addon::<LivePreviewAddon>().unwrap();
        assert!(
            addon.applied_blocks.is_empty(),
            "source must remain visible while parsing"
        );
        assert_eq!(addon.markdown_blocks.len(), 1);
    });
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    cx.update_editor(|editor, window, cx| {
        let renderer = editor
            .addon::<LivePreviewAddon>()
            .unwrap()
            .markdown_blocks
            .values()
            .next()
            .unwrap()
            .1
            .entity_id();
        for row in [3, 4] {
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([Point::new(row, 0)..Point::new(row, 0)]);
            });
            apply_decorations(editor, cx);
            let addon = editor.addon::<LivePreviewAddon>().unwrap();
            let markdown = &addon.markdown_blocks.values().next().unwrap().1;
            assert_eq!(markdown.entity_id(), renderer);
            assert!(!markdown.read(cx).is_parsing());
            assert_eq!(addon.applied_blocks.len(), usize::from(row == 4));
        }
    });
}

#[gpui::test]
async fn test_quote_arrow_navigation_uses_source_rows(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("Before\n\n> text\n>\n>\n>\n> line\nˇ\nAfter");
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);
    cx.dispatch_action(zed_actions::editor::MoveUp);
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        assert_eq!(
            editor
                .selections
                .newest_anchor()
                .head()
                .to_point(&snapshot)
                .row,
            6
        );
    });
    cx.executor().run_until_parked();
    cx.set_state("Before\nˇ\n> text\n>\n> line\n\nAfter");
    cx.executor().run_until_parked();
    cx.dispatch_action(zed_actions::editor::MoveDown);
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        assert_eq!(
            editor
                .selections
                .newest_anchor()
                .head()
                .to_point(&snapshot)
                .row,
            2
        );
    });
}

#[gpui::test]
async fn test_commonmark_quote_structure_and_reveal(cx: &mut TestAppContext) {
    use markdown::parser::{MarkdownEvent, MarkdownTag};

    let mut cx = markdown_test_context(cx).await;
    // CommonMark 0.31.2, examples 239–244 and 250: blank quoted lines
    // separate paragraphs, while unquoted blank lines separate quote blocks.
    for (source, widgets, paragraphs, quotes) in [
        (">", 1, 0, 1),
        (">\n>\n>", 1, 0, 1),
        ("> text\n>", 1, 1, 1),
        ("> text\n> line", 1, 1, 1),
        ("> text\n>\n> line", 1, 2, 1),
        ("> text\n> \n> line", 1, 2, 1),
        ("> text\n>\n>\n>\n> line", 1, 2, 1),
        ("> text\n\n> line", 2, 2, 2),
        ("> text\n>> nested", 1, 2, 2),
        ("> text\n>>", 1, 1, 2),
        ("> text\n\n>", 2, 1, 2),
        (">\n>text", 1, 1, 1),
    ] {
        cx.set_state(&format!("ˇBefore\n\n{source}\n\nAfter"));
        cx.executor().run_until_parked();
        assert_eq!(applied_block_count(&mut cx), widgets, "{source:?}");
        cx.update_editor(|editor, _, cx| {
            let addon = editor.addon::<LivePreviewAddon>().unwrap();
            let mut paragraph_count = 0;
            let mut quote_count = 0;
            for (_, markdown, _) in addon.markdown_blocks.values() {
                for (_, event) in markdown.read(cx).parsed_markdown().events.iter() {
                    match event {
                        MarkdownEvent::Start(MarkdownTag::Paragraph) => paragraph_count += 1,
                        MarkdownEvent::Start(MarkdownTag::BlockQuote(_)) => quote_count += 1,
                        _ => {}
                    }
                }
            }
            assert_eq!(paragraph_count, paragraphs, "{source:?}");
            assert_eq!(quote_count, quotes, "{source:?}");
        });
        cx.set_state(&format!("Before\n\nˇ{source}\n\nAfter"));
        cx.executor().run_until_parked();
        assert_eq!(
            applied_block_count(&mut cx),
            widgets - 1,
            "reveal {source:?}"
        );
        cx.set_state(&format!("Before\n\n{source}\n\nˇAfter"));
        cx.executor().run_until_parked();
        assert_eq!(applied_block_count(&mut cx), widgets, "leave {source:?}");
    }
}

#[gpui::test]
async fn test_quote_border_color_theme_roles(cx: &mut TestAppContext) {
    use settings::MarkdownQuoteBorderColor::*;
    let mut cx = markdown_test_context(cx).await;
    for role in [
        None,
        Some(Text),
        Some(MutedText),
        Some(LineNumber),
        Some(Accent),
        None,
    ] {
        cx.cx.update(|window, cx| {
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |content| {
                    content
                        .markdown_live_preview
                        .get_or_insert_default()
                        .block_quote_border_color = role;
                });
            });
            let colors = cx.theme().colors();
            let expected = match role {
                None | Some(Text) => colors.editor_foreground,
                Some(MutedText) => colors.text_muted,
                Some(LineNumber) => colors.editor_line_number,
                Some(Accent) => colors.text_accent,
            };
            assert_eq!(
                block_markdown_style(window, cx).block_quote_border_color,
                expected
            );
        });
    }
}

#[gpui::test]
async fn test_quote_geometry_settings(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    for (value, expected) in [
        (None, None),
        (Some(2.5), Some(2.5)),
        (Some(0.0), Some(0.0)),
        (Some(-1.0), None),
        (None, None),
    ] {
        cx.cx.update(|window, cx| {
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |content| {
                    let quote = content.markdown_live_preview.get_or_insert_default();
                    quote.block_quote_border_width = value;
                    quote.block_quote_gap = value;
                    quote.block_quote_paragraph_spacing = value;
                });
            });
            let style = block_markdown_style(window, cx);
            assert_eq!(style.block_quote_border_width, expected.map(gpui::px));
            assert_eq!(style.block_quote_gap, expected.map(gpui::px));
            assert_eq!(
                MarkdownLivePreviewSettings::get_global(cx).block_quote_paragraph_spacing,
                expected
            );
            // The override is applied only when rendering a plain quote.
            assert_eq!(style.paragraph_spacing, gpui::px(8.));
        });
    }
}

#[gpui::test]
async fn test_quote_wraps_with_wide_source_line(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.update_editor(|editor, _, cx| {
        editor.set_soft_wrap_mode(language::language_settings::SoftWrap::None, cx);
    });
    let prose = "Ordinary quoted words should wrap within the visible editor. ".repeat(12);
    cx.set_state(&format!(
        "ˇ{}\n\n> {prose}\n>\n> Attribution\n\nAfter",
        "wide ".repeat(500)
    ));
    cx.executor().run_until_parked();
    let bounds = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("quote is rendered");
    let editor_bounds = cx.update_editor(|editor, _, _| *editor.last_bounds().unwrap());
    assert!(
        bounds.right() <= editor_bounds.right(),
        "quote exceeds viewport: {bounds:?}, {editor_bounds:?}"
    );
    assert!(
        bounds.size.height > gpui::px(100.),
        "long quote must wrap over multiple lines: {bounds:?}"
    );
    let mut previous_height = bounds.size.height;
    for width in [900., 450.] {
        cx.cx
            .simulate_resize(gpui::size(gpui::px(width), gpui::px(1080.)));
        cx.executor().run_until_parked();
        let bounds = cx.cx.debug_bounds("mdlp-prose-block").unwrap();
        assert!(
            bounds.right() <= gpui::px(width),
            "quote overflows after resize: {bounds:?}"
        );
        assert!(
            bounds.size.height > previous_height,
            "narrower quote should wrap to more lines: {bounds:?}"
        );
        previous_height = bounds.size.height;
    }
}

#[gpui::test]
async fn test_quote_paragraph_spacing_balances_unused_row_space(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let mut balanced_nonzero_space = false;
    for (font_size, line_height) in [(14., 1.3), (17.5, 1.4)] {
        cx.cx.update(|_, cx| {
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |content| {
                    content.theme.buffer_font_size = Some(font_size.into());
                    content.theme.buffer_line_height =
                        Some(settings::BufferLineHeight::Custom(line_height));
                });
            });
        });
        for width in [420., 800.] {
            cx.cx
                .simulate_resize(gpui::size(gpui::px(width), gpui::px(1080.)));
            for spacing in [None, Some(0.), Some(12.5), Some(48.), None] {
                cx.cx.update(|_, cx| {
                    SettingsStore::update_global(cx, |store, cx| {
                        store.update_user_settings(cx, |content| {
                            content
                                .markdown_live_preview
                                .get_or_insert_default()
                                .block_quote_paragraph_spacing = spacing;
                        });
                    });
                });
                for source in [
                    "> first",
                    "> first\n>\n> second",
                    "> first\n>\n>\n>\n> second",
                    "> first\n>\n> second\n>\n> third",
                    "> A longer quote that wraps across several lines in a narrow editor pane, while retaining the editor line spacing throughout its rendered content.\n>\n> Another paragraph in the same quote.",
                ] {
                    cx.set_state(&format!("ˇBefore\n\n{source}\n\nAfter"));
                    cx.executor().run_until_parked();
                    let quote = cx.cx.debug_bounds("markdown-quote").unwrap();
                    let block = cx.cx.debug_bounds("mdlp-prose-block").unwrap();
                    let space_above = quote.top() - block.top();
                    balanced_nonzero_space |= space_above > gpui::px(1.);
                    cx.update_editor(|editor, window, cx| {
                        let snapshot = editor.display_snapshot(cx);
                        let id = editor.addon::<LivePreviewAddon>().unwrap().applied_blocks[0].block_id;
                        let rows = snapshot
                            .block_for_id(editor::display_map::BlockId::Custom(id))
                            .unwrap()
                            .height();
                        let line_height = editor
                            .style(cx)
                            .text
                            .line_height_in_pixels(window.rem_size());
                        let reserved = line_height * rows as f32;
                        let space_below = block.top() + reserved - quote.bottom();
                        assert!(space_above >= -gpui::px(1.));
                        assert!(space_below >= -gpui::px(1.));
                        // Layout may snap the two edges to neighboring pixels.
                        assert!(
                            (space_above - space_below).abs() <= gpui::px(1.),
                            "unequal quote spacing for {source:?}, spacing={spacing:?}: above={space_above:?}, below={space_below:?}"
                        );
                        let slack = reserved - quote.size.height;
                        assert!(
                            slack >= -gpui::px(1.) && slack < line_height + gpui::px(1.),
                            "more than rounding slack for {source:?}, spacing={spacing:?}: {slack:?}"
                        );
                        let paragraphs = source.lines().filter(|line| line.starts_with("> ")).count();
                        let gaps = gpui::px(spacing.unwrap_or(8.)) * (paragraphs - 1) as f32;
                        let text_height = quote.size.height - gaps;
                        let text_rows = (text_height / line_height).round();
                        assert!(
                            (text_height - line_height * text_rows).abs() <= gpui::px(1.),
                            "wrapped text must retain the editor line height"
                        );
                        if !source.starts_with("> A longer") {
                            assert!(
                                (text_height - line_height * paragraphs as f32).abs() <= gpui::px(1.),
                                "unexpected paragraph gap for {source:?}, spacing={spacing:?}: {quote:?}"
                            );
                        }
                    });
                }
            }
        }
    }
    assert!(balanced_nonzero_space, "exercise visible rounding space");
}

/// A display formula wider than the text area is scaled down to fit it, on
/// both axes so the glyphs keep their shape; anything narrower keeps its
/// natural size. Flex centering would otherwise push the overflow onto the
/// gutter and past the viewport, where no scroll reaches it.
#[test]
fn test_display_math_wider_than_the_text_area_shrinks_to_fit() {
    use gpui::{px, size};

    let fits = fit_display_math(size(px(300.), px(40.)), px(600.));
    assert_eq!(fits, size(px(300.), px(40.)));

    let exact = fit_display_math(size(px(600.), px(40.)), px(600.));
    assert_eq!(exact, size(px(600.), px(40.)));

    let shrunk = fit_display_math(size(px(1200.), px(40.)), px(600.));
    assert_eq!(shrunk, size(px(600.), px(20.)));

    let no_room = fit_display_math(size(px(1200.), px(40.)), px(-10.));
    assert_eq!(no_room, size(px(0.), px(0.)));
}

/// Formulas are painted with `svg()`, which hands the document to gpui and
/// asks it to rasterize at the element's own device size. Two properties of
/// that path are load-bearing and neither is visible to a text assertion:
/// the outlines must still cover pixels once shrunk to a line of prose, and
/// the coverage must land in the alpha channel, because `paint_svg` throws
/// the colours away and keeps only the mask.
#[gpui::test]
fn test_math_svg_rasterizes_to_a_nonempty_alpha_mask(cx: &mut gpui::TestAppContext) {
    let rendered = math_render::render_to_svg(
        r"E(S) = \sum_{i=1}^{c} -p_i \log_2 p_i",
        math_render::MathStyle::Display,
        &math_render::MathTheme::default(),
    )
    .expect("formula should render");

    // The size a display formula occupies at the default buffer font on a
    // retina display: 15px * MATH_FONT_SCALE * 2.
    let drawn_width = gpui::DevicePixels((rendered.width_em * 15.0 * 1.21 * 2.0).round() as i32);

    let image = cx.update(|cx| {
        cx.svg_renderer()
            .parse_svg(rendered.svg.as_bytes())
            .and_then(|svg| {
                cx.svg_renderer().render_parsed(
                    &svg,
                    gpui::SvgSize::Size(gpui::size(drawn_width, drawn_width)),
                )
            })
            .expect("gpui should rasterize the formula")
    });

    let size = image.size(0);
    let frame = &image.as_bytes(0).expect("a rasterized frame");
    let covered = frame.chunks_exact(4).filter(|pixel| pixel[3] > 0).count();
    let total = (size.width.0 * size.height.0) as usize;
    assert!(
        covered * 100 / total >= 5,
        "only {covered}/{total} pixels carry alpha; the formula would paint blank"
    );
}

/// Concealments carry a zero-width space so the fold keeps a display column
/// (`fold_map.rs`), and Zed flags such characters as hidden Unicode by
/// swapping in a visible glyph. That pass must skip placeholder chunks, or
/// every concealed backtick and asterisk leaves a mark behind.
#[gpui::test]
async fn test_concealment_placeholders_are_not_flagged_as_hidden_characters(
    cx: &mut TestAppContext,
) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇplain line\nuse `code` and **bold** here\n");
    cx.executor().run_until_parked();
    assert!(cx.display_text().contains("use code and bold here"));

    let flagged = cx.update_editor(|editor, window, cx| {
        let snapshot = editor.snapshot(window, cx);
        let style = editor::EditorStyle::default();
        let rows = editor::display_map::DisplayRow(0)..editor::display_map::DisplayRow(2);
        snapshot
            .display_snapshot
            .highlighted_chunks(
                rows,
                language::LanguageAwareStyling {
                    tree_sitter: true,
                    diagnostics: false,
                },
                &style,
            )
            .filter(|chunk| {
                matches!(
                    chunk.replacement,
                    Some(editor::display_map::ChunkReplacement::Str(_))
                )
            })
            .map(|chunk| chunk.text.to_string())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        flagged,
        Vec::<String>::new(),
        "concealed markers must not surface the hidden-character glyph"
    );
}

/// Inline code reads like the markdown preview's pill: the content between
/// the backticks carries the `CODE` highlight (plain text color on a faint
/// background), and the backticks themselves are concealed, not styled.
#[gpui::test]
async fn test_inline_code_is_styled_like_the_preview(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state("ˇplain line\nread `refs/refs.bib` and ``a `nested` one`` here\n");
    cx.executor().run_until_parked();
    assert!(
        cx.display_text()
            .contains("read refs/refs.bib and a `nested` one here")
    );
    let editor = cx.editor.clone();
    let mut styled = highlighted_texts(&editor, CODE, &mut cx);
    styled.sort();
    assert_eq!(styled, vec!["a `nested` one", "refs/refs.bib"]);
}

/// Citation groups whose keys resolve render as the note's style's in-text
/// form; a group the renderer has no slot for (a prefix) or one with an
/// unresolved key keeps its chips.
#[gpui::test]
async fn test_citations_render_in_the_document_style(cx: &mut TestAppContext) {
    use project::Fs as _;

    let (editor, fs, cx) = markdown_vault_test_context(
        cx,
        &[
            (
                "Note.md",
                concat!(
                    "---\ncsl: apa\n---\n\n",
                    "As shown in [@smith2020, p. 3] and again [-@smith2020]. ",
                    "Bare @smith2020 agrees. ",
                    "Prefixed [see @smith2020] and unknown [@nope2020] stay.\n",
                ),
            ),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study},\n  author = {Smith, Jane},\n  date = {2020},\n}\n",
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let display = |cx: &mut gpui::VisualTestContext| {
        editor.update(cx, |editor, cx| {
            editor.display_text(cx).replace('\u{200b}', "")
        })
    };
    let text = display(cx);
    assert!(
        text.contains(
            "As shown in (Smith, 2020, p. 3) and again (2020). Bare Smith (2020) agrees."
        ),
        "rendered in APA: {text:?}"
    );
    assert!(
        text.contains("Prefixed see @smith2020 and unknown @nope2020 stay."),
        "unsupported and unresolved groups keep their chips: {text}"
    );

    // Switching the style in the frontmatter re-renders every group.
    fs.save(
        "/vault/Note.md".as_ref(),
        &concat!(
            "---\ncsl: ieee\n---\n\n",
            "As shown in [@smith2020, p. 3] and again [-@smith2020]. ",
            "Bare @smith2020 agrees. ",
            "Prefixed [see @smith2020] and unknown [@nope2020] stay.\n",
        )
        .into(),
        Default::default(),
    )
    .await
    .expect("failed to update the note");
    cx.run_until_parked();
    let text = display(cx);
    assert!(
        text.contains("As shown in [1, p. 3]"),
        "rendered in IEEE after the style change: {text}"
    );
}

/// A `csl:` name that is not bundled must not take the rendering down with
/// it: APA stands in, and the References block says which name failed.
#[gpui::test]
async fn test_an_unknown_style_falls_back_to_apa_and_says_so(cx: &mut TestAppContext) {
    let (editor, _fs, cx) = markdown_vault_test_context(
        cx,
        &[
            (
                "Note.md",
                "---\ncsl: apaa\n---\n\nAs shown in [@smith2020].\n\n## References\n",
            ),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study},\n  author = {Smith, Jane},\n  date = {2020},\n}\n",
            ),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let text = editor.update(cx, |editor, cx| {
        editor.display_text(cx).replace('\u{200b}', "")
    });
    assert!(
        text.contains("As shown in (Smith, 2020)."),
        "APA stands in for the unknown style: {text:?}"
    );
    let note = editor
        .read_with(cx, |editor, _| {
            let addon = editor
                .addon::<LivePreviewAddon>()
                .expect("live preview addon");
            let markers = addon.markers.clone().expect("markers are extracted");
            markers.blocks.iter().find_map(|block| match &block.kind {
                BlockRenderKind::References { note, .. } => Some(note.clone()),
                _ => None,
            })
        })
        .expect("the References heading becomes a references block");
    let note = note.expect("the block carries a note about the unknown style");
    assert!(
        note.text.contains("\"apaa\"") && note.text.contains("APA"),
        "{}",
        note.text
    );
    assert_eq!(note.url.as_ref(), citations::STYLE_LIST_URL);
}

/// `csl:` may point at a `.csl` file in the project; it loads through the
/// project's filesystem and rendering switches to it when it arrives. A file
/// that is not there falls back to APA and says so.
#[gpui::test]
async fn test_a_csl_file_in_the_project_drives_rendering(cx: &mut TestAppContext) {
    use project::Fs as _;

    const TEST_NUMERIC_CSL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<style xmlns="http://purl.org/net/xbiblio/csl" class="in-text" version="1.0">
  <info>
    <title>Test Numeric</title>
    <id>http://example.com/styles/test-numeric</id>
    <updated>2024-01-01T00:00:00+00:00</updated>
  </info>
  <citation>
    <layout prefix="⟨" suffix="⟩" delimiter=", ">
      <text variable="citation-number"/>
    </layout>
  </citation>
  <bibliography>
    <layout>
      <text variable="citation-number" prefix="⟨" suffix="⟩ "/>
      <names variable="author"><name/></names>
      <text variable="title" prefix=". "/>
    </layout>
  </bibliography>
</style>"#;

    let (editor, fs, cx) = markdown_vault_test_context(
        cx,
        &[
            (
                "Note.md",
                "---\ncsl: test-numeric.csl\n---\n\nAs shown in [@smith2020].\n\n## References\n",
            ),
            (
                "refs.bib",
                "@article{smith2020,\n  title = {A Study},\n  author = {Smith, Jane},\n  date = {2020},\n}\n",
            ),
            ("test-numeric.csl", TEST_NUMERIC_CSL),
        ],
        "Note.md",
    )
    .await;
    cx.run_until_parked();

    let display = |cx: &mut gpui::VisualTestContext| {
        editor.update(cx, |editor, cx| {
            editor.display_text(cx).replace('\u{200b}', "")
        })
    };
    let text = display(cx);
    assert!(
        text.contains("As shown in ⟨1⟩."),
        "the project's own style renders the citation: {text:?}"
    );

    // Pointing at a file that is not there falls back to APA and says so.
    fs.save(
        "/vault/Note.md".as_ref(),
        &"---\ncsl: nowhere.csl\n---\n\nAs shown in [@smith2020].\n\n## References\n".into(),
        Default::default(),
    )
    .await
    .expect("failed to update the note");
    cx.run_until_parked();
    let text = display(cx);
    assert!(
        text.contains("As shown in (Smith, 2020)."),
        "APA stands in: {text:?}"
    );
    let note = editor
        .read_with(cx, |editor, _| {
            let addon = editor
                .addon::<LivePreviewAddon>()
                .expect("live preview addon");
            let markers = addon.markers.clone().expect("markers are extracted");
            markers.blocks.iter().find_map(|block| match &block.kind {
                BlockRenderKind::References { note, .. } => Some(note.clone()),
                _ => None,
            })
        })
        .flatten()
        .expect("the References block notes the missing file");
    assert!(
        note.text.contains("nowhere.csl") && note.text.contains("not found"),
        "{}",
        note.text
    );
    assert_eq!(note.url.as_ref(), citations::STYLE_LIST_URL);

    // A dependent style, the common shape of a journal's file, renders with
    // the parent it points at when that file sits beside it.
    fs.insert_file(
        "/vault/journal.csl",
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<style xmlns=\"http://purl.org/net/xbiblio/csl\" version=\"1.0\" default-locale=\"en-US\">\n",
            "  <info><title>Journal</title><id>http://example.com/styles/journal</id>\n",
            "    <link href=\"http://example.com/styles/test-numeric\" rel=\"independent-parent\"/>\n",
            "    <updated>2024-01-01T00:00:00+00:00</updated></info>\n",
            "</style>\n"
        )
        .as_bytes()
        .to_vec(),
    )
    .await;
    fs.save(
        "/vault/Note.md".as_ref(),
        &"---\ncsl: journal.csl\n---\n\nAs shown in [@smith2020].\n\n## References\n".into(),
        Default::default(),
    )
    .await
    .expect("failed to update the note");
    cx.run_until_parked();
    let text = display(cx);
    assert!(
        text.contains("As shown in ⟨1⟩."),
        "the dependent style renders through its parent file: {text:?}"
    );

    // A dependent style whose parent is neither bundled nor beside it falls
    // back to APA, and the note links to the parent's download.
    fs.insert_file(
        "/vault/orphan.csl",
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<style xmlns=\"http://purl.org/net/xbiblio/csl\" version=\"1.0\" default-locale=\"en-US\">\n",
            "  <info><title>Orphan</title><id>http://example.com/styles/orphan</id>\n",
            "    <link href=\"http://www.zotero.org/styles/some-society\" rel=\"independent-parent\"/>\n",
            "    <updated>2024-01-01T00:00:00+00:00</updated></info>\n",
            "</style>\n"
        )
        .as_bytes()
        .to_vec(),
    )
    .await;
    fs.save(
        "/vault/Note.md".as_ref(),
        &"---\ncsl: orphan.csl\n---\n\nAs shown in [@smith2020].\n\n## References\n".into(),
        Default::default(),
    )
    .await
    .expect("failed to update the note");
    cx.run_until_parked();
    let text = display(cx);
    assert!(
        text.contains("As shown in (Smith, 2020)."),
        "APA stands in for the orphaned dependent style: {text:?}"
    );
    let note = editor
        .read_with(cx, |editor, _| {
            let addon = editor
                .addon::<LivePreviewAddon>()
                .expect("live preview addon");
            let markers = addon.markers.clone().expect("markers are extracted");
            markers.blocks.iter().find_map(|block| match &block.kind {
                BlockRenderKind::References { note, .. } => Some(note.clone()),
                _ => None,
            })
        })
        .flatten()
        .expect("the References block notes the missing parent");
    assert!(
        note.text.contains("\"some-society\"") && note.text.contains("some-society.csl"),
        "{}",
        note.text
    );
    assert_eq!(note.link_label.as_ref(), "Download some-society.csl");
    assert_eq!(
        note.url.as_ref(),
        "https://www.zotero.org/styles/some-society"
    );
}

#[test]
fn test_split_cell_math() {
    let describe = |text: &str| {
        split_cell_math(text)
            .into_iter()
            .map(|segment| match segment {
                CellSegment::Text {
                    text,
                    space_before,
                    space_after,
                    ..
                } => format!("text({text}, {space_before}, {space_after})"),
                CellSegment::Math { source, .. } => format!("math({source})"),
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(describe("452600"), ["text(452600, false, false)"]);
    assert_eq!(describe("$i$"), ["math(i)"]);
    assert_eq!(
        describe("$x_1^{(i)}$ (population)"),
        ["math(x_1^{(i)})", "text((population), true, false)"]
    );
    assert_eq!(
        describe("cost $x$, then $$y$$"),
        [
            "text(cost, false, true)",
            "math(x)",
            "text(, then, false, true)",
            "math(y)",
        ]
    );
    // Code spans, escaped dollars and loose delimiters stay text.
    assert_eq!(describe("`$x$`"), ["text(`$x$`, false, false)"]);
    assert_eq!(
        describe(r"\$5 and \$10"),
        [r"text(\$5 and \$10, false, false)"]
    );
    assert_eq!(describe("$ a $"), ["text($ a $, false, false)"]);
    // A closing `$` followed by a digit is a price, not a delimiter.
    assert_eq!(
        describe("($0.20 / $0.80 per 1M) ≈ **$1.00**"),
        ["text(($0.20 / $0.80 per 1M) ≈ **$1.00**, false, false)"]
    );
    assert_eq!(
        describe(r"\( x_i \) and $y$"),
        ["math( x_i )", "text(and, true, true)", "math(y)"]
    );
    assert_eq!(describe(r"`\(x\)`"), [r"text(`\(x\)`, false, false)"]);
    assert_eq!(describe(r"\\(x\\)"), [r"text(\\(x\\), false, false)"]);
    assert_eq!(describe(r"\[x\]"), [r"text(\[x\], false, false)"]);
    assert_eq!(
        describe(r"\(1) see \(z\)"),
        [r"text(\(1) see, false, true)", "math(z)"]
    );
}

#[gpui::test]
async fn test_table_cell_math_is_rendered(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    cx.set_state(indoc::indoc! {r"
        ˇplain line

        | $i$ | $x_1^{(i)}$ (population) |
        | --- | --- |
        | 1 | 322 |
    "});
    cx.executor().run_until_parked();
    assert_eq!(applied_block_count(&mut cx), 1);

    let rendered = cx.update(|_, cx| {
        let mut sources = cx
            .try_global::<MathCache>()
            .map(|cache| {
                cache
                    .entries
                    .iter()
                    .filter(|(_, entry)| matches!(entry, MathEntry::Ready { .. }))
                    .map(|(key, _)| key.source.to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        sources.sort();
        sources
    });
    assert_eq!(rendered, ["i", "x_1^{(i)}"]);

    // The formula and the text after it share one line, not one line each.
    let mixed = cx
        .cx
        .debug_bounds("mdlp-cell-h-1")
        .expect("header cell rendered");
    let plain = cx
        .cx
        .debug_bounds("mdlp-cell-0-1")
        .expect("data cell rendered");
    assert!(
        mixed.size.height < plain.size.height * 1.5,
        "a cell with math must stay one line tall, got mixed={:?} plain={:?}",
        mixed.size,
        plain.size
    );

    let formula = cx
        .cx
        .debug_bounds("mdlp-cell-h-1-piece-0")
        .expect("formula rendered");
    let label = cx
        .cx
        .debug_bounds("mdlp-cell-h-1-piece-1")
        .expect("label rendered");
    assert!(
        (formula.center().y - label.center().y).abs() <= gpui::px(2.),
        "a formula must sit on the line of the text beside it, got formula={formula:?} label={label:?}"
    );
    assert!(
        formula.right() <= label.left(),
        "the label must follow the formula, got formula={formula:?} label={label:?}"
    );
}

#[gpui::test]
async fn test_inline_fraction_row_keeps_clear_of_its_neighbours(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;

    // A text-style fraction measures just under one line, so a row grown only
    // past the line's height leaves it touching the fraction on the next row.
    cx.set_state(indoc::indoc! {r"
        ˇplain line
        * $\frac{dy}{dx}$: derivative
        * $\frac{\partial y}{\partial x}$: partial derivative
        * $\int_a^b f(x) \;dx$: definite integral
        * $x_{ij}$, $[\mathbf{X}]_{ij}$: an element
        * $\textrm{Var}(X)$: variance, equal to $\sigma^2_X$
    "});
    cx.executor().run_until_parked();
    let heights = cx.update_editor(|editor, _, cx| {
        let display = editor.display_snapshot(cx);
        (0..6)
            .map(|row| {
                display
                    .line_style_for_row(editor::display_map::DisplayRow(row))
                    .map(|style| style.line_height)
            })
            .collect::<Vec<_>>()
    });
    assert!(
        heights[1].is_some_and(|height| height > 1.0) && heights[2] == heights[1],
        "fraction rows must grow past the line: {heights:?}"
    );
    assert!(
        heights[3]
            .zip(heights[1])
            .is_some_and(|(integral, fraction)| integral > fraction),
        "an integral with limits is taller than a fraction: {heights:?}"
    );
    assert_eq!(
        [heights[0], heights[4], heights[5]],
        [None, None, None],
        "subscripts and delimiters keep the base height: {heights:?}"
    );
}

#[gpui::test]
async fn test_table_with_math_pipes_renders_and_edits(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let source = indoc::indoc! {r"
        Measurements
        | Run | Count | Mean | Range | Amplitude $\langle\max|m_h|\rangle$, $\langle|b_v|\rangle$ |
        | --- | ---: | ---: | ---: | --- |
        | First | 25 | 1.2 | 0.8 | $|β|$ |
        | Final | 50 | 1.4 | 1.1 | 1.2 |
    "};
    cx.set_state(&format!("ˇ{source}"));
    cx.executor().run_until_parked();
    assert!(cx.cx.debug_bounds("mdlp-cell-1-4").is_some());
    let cell = cx.update_editor(|editor, _, cx| {
        let markers = extract_markers(editor, cx).expect("Markdown markers");
        let tables: Vec<_> = markers
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockRenderKind::Table(table) => Some(table),
                _ => None,
            })
            .collect();
        let [table] = tables.as_slice() else {
            panic!("expected one table")
        };
        assert_eq!(table.header.len(), 5);
        assert_eq!(table.rows.len(), 2);
        assert!(table.rows.iter().all(|row| row.len() == 5));
        for formula in [r"\langle\max|m_h|\rangle", r"\langle|b_v|\rangle", "|β|"] {
            assert!(
                cx.global::<MathCache>().entries.iter().any(|(key, entry)| {
                    key.source.as_ref() == formula && matches!(entry, MathEntry::Ready { .. })
                }),
                "missing rendered formula {formula}"
            );
        }
        table.rows[0][3].clone()
    });
    let editor = cx.editor.downgrade();
    cx.update(|window, cx| start_cell_edit(editor, cell, None, window, cx));
    cx.update_editor(|editor, window, cx| {
        let cell = editor
            .addon::<LivePreviewAddon>()
            .unwrap()
            .active_cell
            .as_ref()
            .unwrap()
            .editor
            .clone();
        cell.update(cx, |editor, cx| {
            editor.set_text("0.7 $|x|$ (a|b)", window, cx)
        });
        commit_active_cell(editor, cx);
    });
    assert_eq!(cx.buffer_text(), source.replace("0.8", r"0.7 $|x|$ (a\|b)"));
}

#[gpui::test]
async fn test_table_math_recovery_requires_a_matching_width(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {r"
        ˇPrices

        | $5 | US$ |
        | --- | --- |
        | $|x|$ | ok |

        | $|x|$ | extra | extra |
        | --- | --- |

        ```markdown
        | $|x|$ | code |
        | --- | --- |
        ```
    "});
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let markers = extract_markers(editor, cx).unwrap();
        let mut tables = markers.blocks.iter().filter_map(|block| match &block.kind {
            BlockRenderKind::Table(table) => Some(table),
            _ => None,
        });
        let table = tables.next().expect("price table");
        assert!(tables.next().is_none());
        let texts = |row: &[Range<Anchor>]| {
            row.iter()
                .map(|cell| table_cell_text(cell, &snapshot))
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(&table.header), ["$5", "US$"]);
        assert_eq!(texts(&table.rows[0]), ["$|x|$", "ok"]);
    });
}

#[gpui::test]
async fn test_remote_relative_markdown_link_renders_pdf(
    cx: &mut TestAppContext,
    server_cx: &mut TestAppContext,
) {
    use project::Fs as _;
    use remote::RemoteClient;
    use remote_server::{HeadlessAppState, HeadlessProject};
    use std::time::{Duration, Instant};
    use util::path;

    const MARKDOWN: &str = "[Raine, 1991](refs/sample.pdf)\n";
    let directory = tempfile::tempdir().expect("create fixture directory");
    let manuscript = directory.path().join("manuscript");
    std::fs::create_dir_all(manuscript.join("refs")).expect("create reference directory");
    let draft = manuscript.join("draft.md");
    let reference = manuscript.join("refs/sample.pdf");
    std::fs::write(&draft, MARKDOWN).expect("write draft");

    let mut pdf = String::from("%PDF-1.7\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] /Contents 4 0 R >>",
        "<< /Length 0 >>\nstream\nendstream",
    ];
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    std::fs::write(&reference, pdf).expect("write sample PDF");

    cx.executor().allow_parking();
    init_test(cx);
    cx.update(|cx| {
        release_channel::init(semver::Version::new(0, 0, 0), cx);
        pdf_viewer::init(cx);
    });
    server_cx.update(|cx| release_channel::init(semver::Version::new(0, 0, 0), cx));
    let (options, session, _) = RemoteClient::fake_server(cx, server_cx);
    server_cx.update(HeadlessProject::init);
    let server_fs = project::FakeFs::new(server_cx.executor());
    server_fs
        .create_dir(path!("/workspace/manuscript/refs").as_ref())
        .await
        .expect("create remote reference directory");
    server_fs
        .insert_file(
            path!("/workspace/manuscript/draft.md"),
            std::fs::read(&draft).expect("read draft fixture"),
        )
        .await;
    server_fs
        .insert_file(
            path!("/workspace/manuscript/refs/sample.pdf"),
            std::fs::read(&reference).expect("read PDF fixture"),
        )
        .await;
    let _headless = server_cx.new(|cx| {
        HeadlessProject::new(
            HeadlessAppState {
                session: session.clone(),
                fs: server_fs.clone(),
                http_client: Arc::new(http_client::BlockedHttpClient),
                managed_resources: HeadlessProject::create_managed_resources(session, cx),
                languages: Arc::new(language::LanguageRegistry::new(
                    cx.background_executor().clone(),
                )),
                extension_host_proxy: Arc::new(extension::ExtensionHostProxy::new()),
                startup_time: Instant::now(),
            },
            false,
            cx,
        )
    });
    let remote_client = RemoteClient::connect_mock(options, cx).await;
    let client_fs = project::FakeFs::new(cx.executor());
    let languages = Arc::new(language::LanguageRegistry::test(cx.executor()));
    let markdown = language::markdown_lang();
    languages.add(markdown.clone());
    languages.add(markdown_inline_lang());
    let project = cx.update(|cx| {
        let client = client::Client::new(
            Arc::new(clock::FakeSystemClock::new()),
            http_client::FakeHttpClient::with_404_response(),
            cx,
        );
        project::Project::init(&client, cx);
        let user_store = cx.new(|cx| client::UserStore::new(client.clone(), cx));
        let managed_resources = cx.new(|_| managed_resources::ManagedResourceStore::default());
        project::Project::remote(
            remote_client,
            client,
            managed_resources,
            user_store,
            languages,
            client_fs,
            false,
            cx,
        )
    });
    let (worktree, _) = project
        .update(cx, |project, cx| {
            project.find_or_create_worktree(path!("/workspace"), true, cx)
        })
        .await
        .expect("open remote workspace root");
    let worktree_id = worktree.read_with(cx, |worktree, _| worktree.id());
    let path = project::ProjectPath {
        worktree_id,
        path: util::rel_path::rel_path("manuscript/draft.md").into(),
    };
    let (workspace, cx) =
        cx.add_window_view(|window, cx| workspace::Workspace::test_new(project, window, cx));
    let editor = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_path(path, None, true, window, cx)
        })
        .await
        .expect("open remote draft")
        .downcast::<Editor>()
        .expect("draft opens in the editor");
    editor.update(cx, |editor, cx| {
        let buffer = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .expect("draft buffer");
        buffer.update(cx, |buffer, cx| {
            assert!(buffer.file().expect("remote file").as_local().is_none());
            buffer.set_language(Some(markdown), cx);
        });
    });
    cx.run_until_parked();
    let destination = editor.read_with(cx, |editor, cx| {
        extract_markers(editor, cx)
            .expect("draft Markdown markers")
            .inline
            .into_iter()
            .find_map(|marker| match marker.kind {
                InlineKind::Link { destination, label } if label.as_ref() == "Raine, 1991" => {
                    Some(destination)
                }
                _ => None,
            })
            .expect("extract the relative PDF link from the draft")
    });
    cx.update(|window, cx| open_link(&editor.downgrade(), &destination, window, cx));

    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.debug_bounds("pdf-page-0").is_none() && Instant::now() < deadline {
        cx.executor().timer(Duration::from_millis(25)).await;
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("pdf-page-0").is_some(),
        "the draft's relative link must render the first page of the remote PDF"
    );
    workspace.read_with(cx, |workspace, cx| {
        let active_item = workspace.active_item(cx).expect("PDF viewer is active");
        assert_eq!(
            active_item.project_path(cx),
            Some(project::ProjectPath {
                worktree_id,
                path: util::rel_path::rel_path("manuscript/refs/sample.pdf").into(),
            }),
        );
    });

    cx.update(|window, cx| {
        open_markdown_link(&editor.downgrade(), "refs/missing.md", window, cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert!(
            workspace.has_notification(&workspace::notifications::NotificationId::Named(
                "markdown-live-preview-link".into()
            )),
            "a missing remote link must show a toast"
        );
        assert_eq!(workspace.items(cx).count(), 2);
    });
    assert!(
        !server_fs
            .is_file(path!("/workspace/manuscript/refs/missing.md").as_ref())
            .await
    );
}

const WIDE_MERMAID_NOTE: &str = indoc::indoc! {"
    ˇplain line

    ```mermaid
    flowchart LR
      A[Alpha alpha alpha] --> B[Bravo bravo bravo] --> C[Charlie charlie charlie] --> D[Delta delta delta] --> E[Echo echo echo]
    ```

    after
"};

/// Lets the vendor renderer finish its background Mermaid layout, raster, and
/// debounced zoom re-raster.
fn settle_mermaid(cx: &mut EditorTestContext) {
    for _ in 0..5 {
        cx.executor().run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
    }
    cx.executor().run_until_parked();
}

/// Live preview leaves in-place diagram zoom to the vendor `markdown` crate
/// (#208): Cmd/Ctrl+scroll over a rendered diagram must reach its handler
/// ahead of the editor's own scroll listener, and the zoom must survive the
/// recompute that an edit above the diagram triggers.
#[gpui::test]
async fn test_mermaid_zooms_in_place_with_modified_scroll(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(WIDE_MERMAID_NOTE);
    settle_mermaid(&mut cx);
    let before = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("the diagram should render as a block");
    let scroll_before =
        cx.update_editor(|editor, window, cx| editor.snapshot(window, cx).scroll_position());

    for _ in 0..5 {
        cx.cx.simulate_event(gpui::ScrollEvent {
            position: before.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0., 1.)),
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            touch_phase: gpui::TouchPhase::Moved,
            source: Default::default(),
        });
    }
    settle_mermaid(&mut cx);

    let zoomed = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("the zoomed diagram should still render");
    assert!(
        zoomed.size.height > before.size.height,
        "Cmd+scroll should zoom the diagram in: {before:?} -> {zoomed:?}"
    );
    let scroll_after =
        cx.update_editor(|editor, window, cx| editor.snapshot(window, cx).scroll_position());
    assert_eq!(
        scroll_before, scroll_after,
        "the zoom gesture must not also scroll the note"
    );

    cx.update_editor(|editor, window, cx| editor.handle_input("x", window, cx));
    settle_mermaid(&mut cx);
    let after_edit = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("the diagram should still render after an edit above it");
    assert_eq!(
        after_edit.size, zoomed.size,
        "an edit above the diagram must keep its zoom"
    );
}

#[gpui::test]
async fn test_open_diagram_button_only_on_mermaid_blocks(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(WIDE_MERMAID_NOTE);
    settle_mermaid(&mut cx);
    assert!(
        cx.cx.debug_bounds("mdlp-open-diagram").is_some(),
        "a rendered diagram should offer to open in its own tab"
    );

    cx.set_state(indoc::indoc! {"
        ˇplain line

        ```rust
        fn main() {}
        ```
    "});
    settle_mermaid(&mut cx);
    assert!(cx.cx.debug_bounds("mdlp-prose-block").is_some());
    assert!(
        cx.cx.debug_bounds("mdlp-open-diagram").is_none(),
        "an ordinary code block is not a diagram"
    );
}

#[gpui::test]
async fn test_open_diagram_click_keeps_the_block_rendered(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(WIDE_MERMAID_NOTE);
    settle_mermaid(&mut cx);
    let block = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("the diagram should render as a block");
    cx.cx
        .simulate_mouse_move(block.center(), None, Modifiers::default());
    cx.executor().run_until_parked();
    let button = cx
        .cx
        .debug_bounds("mdlp-open-diagram")
        .expect("the button should render");
    let selection_before = cx.update_editor(|editor, _, cx| {
        editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx))
            .range()
    });
    cx.cx.simulate_click(button.center(), Modifiers::default());
    settle_mermaid(&mut cx);

    assert!(
        cx.cx.debug_bounds("mdlp-prose-block").is_some(),
        "clicking the button must not reveal the diagram's source"
    );
    let selection_after = cx.update_editor(|editor, _, cx| {
        editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx))
            .range()
    });
    assert_eq!(selection_before, selection_after);
}

/// Suzuri cannot ship Mermaid's ELK layout (EPL-2.0), so `"layout": "layered"` is
/// the documented way to get a cleaner layout for a busy flowchart (#227). merman
/// rejects an explicitly requested layout whose feature is not compiled in, so
/// this fails if a merge drops `layout-layered` from `mermaid_render`.
#[gpui::test]
async fn test_mermaid_layered_layout_is_available(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    let source = indoc::indoc! {r#"
        %%{init: {"layout": "layered"}}%%
        flowchart LR
            Computer --> Box
            subgraph Room
                Board
            end
            Box <--> Board
    "#};
    let result = cx.update(|_, cx| {
        let theme = crate::diagram_tab::mermaid_theme(cx);
        mermaid_render::render_to_svg(source, &theme, &cx.svg_renderer())
    });
    assert!(
        result.is_ok(),
        "layered layout failed to render: {:?}",
        result.err()
    );
}

/// A diagram wider than the note keeps its natural size and scrolls sideways
/// rather than shrinking to the editor's width (zed#61051), which the docs
/// promise. A fitted diagram would get shorter in a narrow window.
#[gpui::test]
async fn test_wide_mermaid_keeps_natural_size_in_narrow_window(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        ```mermaid
        flowchart LR
          A[Alpha alpha alpha] --> B[Bravo bravo bravo] --> C[Charlie charlie charlie] --> D[Delta delta delta] --> E[Echo echo echo] --> F[Foxtrot foxtrot] --> G[Golf golf golf] --> H[Hotel hotel] --> I[India india] --> J[Juliet juliet] --> K[Kilo kilo kilo] --> L[Lima lima lima]
        ```

        after
    "});
    settle_mermaid(&mut cx);
    let wide = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("the diagram should render as a block");
    cx.cx
        .simulate_resize(gpui::size(gpui::px(600.), gpui::px(1080.)));
    settle_mermaid(&mut cx);
    let narrow = cx
        .cx
        .debug_bounds("mdlp-prose-block")
        .expect("the diagram should still render");
    assert!(narrow.size.width < wide.size.width);
    assert_eq!(
        narrow.size.height, wide.size.height,
        "a wide diagram should scroll, not shrink, in a narrow window"
    );
}

#[test]
fn test_mermaid_diagram_source() {
    use crate::diagram_tab::mermaid_diagram_source;

    assert_eq!(
        mermaid_diagram_source("```mermaid\nflowchart LR\n  A --> B\n```\n").as_deref(),
        Some("flowchart LR\n  A --> B")
    );
    assert_eq!(
        mermaid_diagram_source("~~~mermaid 150\ngraph TD\n  A\n~~~\n").as_deref(),
        Some("graph TD\n  A"),
        "a tilde fence with a scale is still a diagram"
    );
    assert_eq!(
        mermaid_diagram_source("```mermaidish\ngraph TD\n```\n"),
        None
    );
    assert_eq!(mermaid_diagram_source("```rust\nfn main() {}\n```\n"), None);
    assert_eq!(mermaid_diagram_source("```mermaid\n```\n"), None);
}

#[gpui::test]
fn test_diagram_png_is_sharper_than_inline(cx: &mut TestAppContext) {
    init_test(cx);
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory
        .path()
        .join("nested")
        .join("note diagram at line 3.png");
    let (theme, svg_renderer) =
        cx.update(|cx| (crate::diagram_tab::mermaid_theme(cx), cx.svg_renderer()));

    crate::diagram_tab::write_diagram_png("flowchart LR\n  A --> B", &theme, &svg_renderer, &path)
        .expect("the diagram should render to a PNG");

    let natural = {
        let svg = mermaid_render::render_to_svg("flowchart LR\n  A --> B", &theme, &svg_renderer)
            .expect("svg");
        let tree = svg_renderer.parse_svg(svg.as_bytes()).expect("parse");
        svg_renderer
            .render_parsed(&tree, 0.5)
            .expect("raster")
            .size(0)
    };
    let png = image::open(&path).expect("the file should be a readable PNG");
    // resvg rounds each raster's size to whole pixels.
    assert!(
        (png.width() as i32 - natural.width.0 * 3).abs() <= 3,
        "expected about 3x the natural width {natural:?}, got {}",
        png.width()
    );
    let pixels = png.to_rgba8();
    assert!(
        pixels.pixels().all(|pixel| pixel.0[3] == 255),
        "the image viewer draws a checkerboard behind transparency"
    );
    let corner = *pixels.get_pixel(0, 0);
    assert!(
        pixels.pixels().any(|pixel| *pixel != corner),
        "the diagram should not be blank"
    );

    assert!(
        crate::diagram_tab::write_diagram_png("not a diagram", &theme, &svg_renderer, &path)
            .is_err(),
        "an unparseable diagram should report an error rather than write a file"
    );
}

const WIDE_CODE_FONT: &str = "Wide Code";

/// The test text system, except that `WIDE_CODE_FONT` is twice as wide.
struct WideCodeTextSystem(gpui::NoopTextSystem);

impl gpui::PlatformTextSystem for WideCodeTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
        self.0.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        self.0.all_font_names()
    }

    fn font_id(&self, descriptor: &Font) -> anyhow::Result<gpui::FontId> {
        if descriptor.family == WIDE_CODE_FONT {
            Ok(gpui::FontId(2))
        } else {
            self.0.font_id(descriptor)
        }
    }

    fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
        self.0.font_metrics(font_id)
    }

    fn typographic_bounds(
        &self,
        font_id: gpui::FontId,
        glyph_id: gpui::GlyphId,
    ) -> anyhow::Result<gpui::Bounds<f32>> {
        self.0.typographic_bounds(font_id, glyph_id)
    }

    fn advance(
        &self,
        font_id: gpui::FontId,
        glyph_id: gpui::GlyphId,
    ) -> anyhow::Result<gpui::Size<f32>> {
        self.0.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
        self.0.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(
        &self,
        params: &gpui::RenderGlyphParams,
    ) -> anyhow::Result<gpui::Bounds<gpui::DevicePixels>> {
        self.0.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &gpui::RenderGlyphParams,
        raster_bounds: gpui::Bounds<gpui::DevicePixels>,
    ) -> anyhow::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
        self.0.rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(
        &self,
        text: &str,
        font_size: gpui::Pixels,
        runs: &[gpui::FontRun],
    ) -> gpui::LineLayout {
        let mut layout = self.0.layout_line(text, font_size, runs);
        let mut wide = Vec::new();
        let mut offset = 0;
        for run in runs {
            if run.font_id == gpui::FontId(2) {
                wide.push(offset..offset + run.len);
            }
            offset += run.len;
        }
        let width = layout.width;
        let mut added = gpui::px(0.);
        for run in &mut layout.runs {
            let glyphs = run.glyphs.iter().cloned().collect::<Vec<_>>();
            let mut shaped = gpui::ShapedGlyphs::default();
            for (index, glyph) in glyphs.iter().enumerate() {
                let end = glyphs.get(index + 1).map_or(width, |next| next.position.x);
                let mut moved = glyph.clone();
                moved.position.x += added;
                shaped.push(moved);
                if wide.iter().any(|range| range.contains(&glyph.index)) {
                    added += end - glyph.position.x;
                }
            }
            run.glyphs = shaped;
        }
        layout.width += added;
        layout
    }

    fn recommended_rendering_mode(
        &self,
        font_id: gpui::FontId,
        font_size: gpui::Pixels,
    ) -> gpui::TextRenderingMode {
        self.0.recommended_rendering_mode(font_id, font_size)
    }
}

/// The text of each display row, with the width the editor draws it at.
fn display_rows(cx: &mut EditorTestContext) -> Vec<(String, f32)> {
    cx.update_editor(|editor, window, cx| {
        let details = editor.text_layout_details(window, cx);
        let snapshot = editor.display_snapshot(cx);
        snapshot
            .text()
            .split('\n')
            .enumerate()
            .map(|(row, text)| {
                let row = editor::display_map::DisplayRow(row as u32);
                let width = snapshot.layout_row(row, &details).width;
                (text.to_string(), f32::from(width))
            })
            .collect()
    })
}

fn set_code_font(cx: &mut EditorTestContext, family: Option<&'static str>) {
    cx.cx.update(|_window, cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content
                    .markdown_preview
                    .get_or_insert_default()
                    .code_font_family =
                    family.map(|family| settings::FontFamilyName(family.into()));
            });
        });
    });
    cx.executor().run_until_parked();
}

#[test]
fn test_inline_code_is_drawn_and_wrapped_in_the_code_font() {
    let cx = TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        None,
        Arc::new(WideCodeTextSystem(gpui::NoopTextSystem)),
    );
    let mut test_cx = cx.clone();
    cx.foreground_executor().clone().block_test(async move {
        let mut cx = markdown_test_context(&mut test_cx).await;
        // Wide enough for the long line in the note font, but not in the code font.
        let columns = 36;
        cx.cx.update(|_window, cx| {
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |content| {
                    let defaults = &mut content.project.all_languages.defaults;
                    defaults.soft_wrap = Some(language::language_settings::SoftWrap::Bounded);
                    defaults.preferred_line_length = Some(columns);
                });
            });
        });

        cx.set_state("ˇtop\n\nab `cd` ef\n\none `two three four five` six\n");
        cx.executor().run_until_parked();
        let plain = display_rows(&mut cx);
        let row = |rows: &[(String, f32)], text: &str| {
            rows.iter()
                .find(|(row, _)| row.replace('\u{200b}', "").contains(text))
                .map(|(_, width)| *width)
        };
        let plain_width = row(&plain, "ab cd ef").expect("the line is one row");
        assert!(row(&plain, "one two three four five six").is_some());

        set_code_font(&mut cx, Some(WIDE_CODE_FONT));
        let code = display_rows(&mut cx);
        let character = cx.update_editor(|editor, window, cx| {
            let font_id = window
                .text_system()
                .resolve_font(&editor.style(cx).text.font());
            let font_size = theme_settings::ThemeSettings::get_global(cx).buffer_font_size(cx);
            f32::from(window.text_system().layout_width(font_id, font_size, 'm'))
        });
        let code_width = row(&code, "ab cd ef").expect("the line is one row");
        assert!(
            (code_width - plain_width - 2. * character).abs() < 0.01,
            "only `cd` is drawn wide: {plain_width} then {code_width}"
        );
        assert!(
            code.len() > plain.len(),
            "the wide code no longer fits on one row: {code:?}"
        );
        for (text, width) in &code {
            let drawn = text.trim_end().chars().count();
            let trailing = (text.chars().count() - drawn) as f32 * 2. * character;
            assert!(
                width - trailing <= columns as f32 * character + 0.01,
                "{text:?} is {width} wide"
            );
        }

        // New text before the code must not leave the rows wrapped for the
        // places the code used to be.
        cx.update_editor(|editor, window, cx| {
            editor.insert("new line\n", window, cx);
        });
        cx.executor().run_until_parked();
        let rows = display_rows(&mut cx);
        assert_eq!(rows.len(), code.len() + 1, "{code:?} then {rows:?}");

        set_code_font(&mut cx, None);
        assert_eq!(display_rows(&mut cx).len(), plain.len() + 1);

        // Showing source drops the code font along with the note font.
        set_code_font(&mut cx, Some(WIDE_CODE_FONT));
        cx.update_editor(|editor, _window, cx| {
            if let Some(addon) = editor.addon_mut::<LivePreviewAddon>() {
                addon.enabled_override = Some(false);
            }
            recompute(editor, cx);
        });
        cx.executor().run_until_parked();
        cx.update_editor(|editor, _window, cx| {
            for key in [
                HighlightKey::MarkdownLivePreview(CODE),
                HighlightKey::Font(WIDE_CODE_FONT),
            ] {
                assert!(editor.text_highlights(key, cx).is_none(), "{key:?}");
            }
        });

        cx.cx.update(|window, cx| {
            let style = block_markdown_style(window, cx);
            let wide = Some(SharedString::from(WIDE_CODE_FONT));
            assert_eq!(style.inline_code.font_family, wide);
            assert_eq!(style.code_block.text.font_family, wide);
        });
    });
    cx.quit();
}

#[test]
fn test_callout_tags_follow_the_rules_of_the_note() {
    let unchanged = |text: &str| assert_eq!(callout_markdown(text), text);
    assert_eq!(
        callout_markdown("#Daily and #area/methods-."),
        "[#Daily](<suzuri-tag:Daily>) and [#area/methods](<suzuri-tag:area/methods>)-."
    );
    assert_eq!(
        callout_markdown("#_my_draft_ next"),
        "[#\\_my\\_draft\\_](<suzuri-tag:_my_draft_>) next"
    );
    assert_eq!(
        callout_markdown("[[Note#part]] #a"),
        "[Note#part](<suzuri-wikilink:Note#part>) [#a](<suzuri-tag:a>)"
    );
    unchanged("see #1, example.com/#top and \\#not");
    unchanged("`#code` and [#label](https://example.com/#x)");
    unchanged("```\n#include\n```");
    unchanged("# Heading");
}

#[test]
fn test_callout_titles_stay_one_line_of_text() {
    for (title, expected) in [
        ("1. Goals", "1\\. Goals"),
        ("# Goals", "\\# Goals"),
        ("- Goals", "\\- Goals"),
        ("**Goals** for [[Daily]]", "**Goals** for [[Daily]]"),
        ("#Daily", "#Daily"),
        ("2026 goals", "2026 goals"),
    ] {
        assert_eq!(inline_only_markdown(title), expected);
    }
}

#[gpui::test]
async fn test_a_link_in_a_callout_title_opens_without_toggling(cx: &mut TestAppContext) {
    let mut cx = markdown_test_context(cx).await;
    cx.set_state(indoc::indoc! {"
        ˇplain line

        > [!note]- [site](https://example.com) more #tag
        > Body text.

        > [!tip] [other](https://example.org) plain words
        > Body text.
    "});
    cx.executor().run_until_parked();
    // Where the title's text begins: after the row's icon and gap.
    let click_text = |selector: &'static str, x: f32, cx: &mut EditorTestContext| {
        let row = cx.cx.debug_bounds(selector).expect("the title is rendered");
        let position = gpui::point(row.left() + gpui::px(x), row.center().y);
        cx.cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.cx.simulate_click(position, Modifiers::none());
        cx.executor().run_until_parked();
    };
    let folded_count = |cx: &mut EditorTestContext| {
        callout_collapse_states(cx)
            .into_iter()
            .filter(|collapsed| *collapsed)
            .count()
    };
    let folded = "mdlp-callout-title-[site](https://example.com) more #tag";
    assert_eq!(folded_count(&mut cx), 1);

    click_text(folded, 30., &mut cx);
    assert_eq!(cx.cx.opened_url().as_deref(), Some("https://example.com"));
    assert_eq!(
        folded_count(&mut cx),
        1,
        "following the link must not unfold the callout"
    );

    // The words and the tag beside the link still toggle it.
    click_text(folded, 80., &mut cx);
    assert_eq!(folded_count(&mut cx), 0);
    click_text(folded, 125., &mut cx);
    assert_eq!(folded_count(&mut cx), 1);
    assert!(!cx.display_text().contains("[!note]"));

    // With nothing to toggle, the words reveal the source.
    let plain = "mdlp-callout-title-[other](https://example.org) plain words";
    click_text(plain, 30., &mut cx);
    assert_eq!(cx.cx.opened_url().as_deref(), Some("https://example.org"));
    assert!(!cx.display_text().contains("[!tip]"));
    click_text(plain, 110., &mut cx);
    assert!(
        cx.display_text().contains("> [!tip]"),
        "{}",
        cx.display_text()
    );
}
