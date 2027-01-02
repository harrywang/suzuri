// SUZURI: Exercise concealed heading source through real Vim input and the live-preview addon.
use super::VimTestContext;
use crate::state::Mode;
use editor::ToPoint as _;

async fn markdown_context(cx: &mut gpui::TestAppContext, text: &str) -> VimTestContext {
    VimTestContext::init(cx);
    cx.update(markdown_live_preview::init);
    let mut context = VimTestContext::new_markdown_with_rust(cx).await;
    context.update_workspace(|workspace, _, cx| {
        workspace
            .project()
            .read(cx)
            .languages()
            .add(std::sync::Arc::new(language::Language::new(
                language::LanguageConfig {
                    name: "Markdown-Inline".into(),
                    hidden: true,
                    ..Default::default()
                },
                Some(tree_sitter_md::INLINE_LANGUAGE.into()),
            )));
    });
    context.set_state(text, Mode::Normal);
    context.executor().run_until_parked();
    context
}

#[gpui::test]
async fn test_native_heading_delete_previous_line(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    assert_eq!(cx.display_text(), "above\nHeading\nbody");
    cx.simulate_keystrokes("d d");
    assert_eq!(cx.buffer_text(), "## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_delete_blank_previous_line(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ\n## Heading\nbody").await;
    cx.simulate_keystrokes("d d");
    assert_eq!(cx.buffer_text(), "## Heading\nbody");
    cx.simulate_keystrokes("u");
    assert_eq!(cx.buffer_text(), "\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_counted_delete(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇone\ntwo\n## Heading\nbody").await;
    cx.simulate_keystrokes("2 d d");
    assert_eq!(cx.buffer_text(), "## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_visual_line_delete(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("shift-v d");
    assert_eq!(cx.buffer_text(), "## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_yank_and_paste(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("j y y p");
    assert_eq!(cx.buffer_text(), "above\n## Heading\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_change_previous_line(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("c c r e p l a c e escape");
    assert_eq!(cx.buffer_text(), "replace\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_delete_and_paste(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("j d d shift-p");
    assert_eq!(cx.buffer_text(), "above\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_join_and_undo(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("shift-j");
    assert_eq!(cx.buffer_text(), "above ## Heading\nbody");
    cx.simulate_keystrokes("u");
    assert_eq!(cx.buffer_text(), "above\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_insert_line_above(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("j shift-o n e w escape");
    assert_eq!(cx.buffer_text(), "above\nnew\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_delete_all_levels(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ").await;
    for level in 1..=6 {
        let prefix = "#".repeat(level);
        cx.set_state(&format!("ˇ\n{prefix} Heading\nbody"), Mode::Normal);
        cx.executor().run_until_parked();
        cx.simulate_keystrokes("d d");
        assert_eq!(cx.buffer_text(), format!("{prefix} Heading\nbody"));
        cx.executor().run_until_parked();
        cx.update_editor(|editor, _, cx| {
            assert!(
                editor
                    .display_snapshot(cx)
                    .line_style_for_row(editor::display_map::DisplayRow(0))
                    .is_some(),
                "heading lost typography after dd"
            );
        });
    }
}

#[gpui::test]
async fn test_native_heading_delete_through_heading(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Remove\n## Keep\nbody").await;
    cx.simulate_keystrokes("2 d d");
    assert_eq!(cx.buffer_text(), "## Keep\nbody");
    cx.simulate_keystrokes("u");
    assert_eq!(cx.buffer_text(), "above\n## Remove\n## Keep\nbody");
}

#[gpui::test]
async fn test_native_heading_visual_delete_through_heading(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Remove\n## Keep\nbody").await;
    cx.simulate_keystrokes("shift-v j d");
    assert_eq!(cx.buffer_text(), "## Keep\nbody");
}

#[gpui::test]
async fn test_native_heading_delete_before_eof_heading(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading").await;
    cx.simulate_keystrokes("d d");
    assert_eq!(cx.buffer_text(), "## Heading");
}

#[gpui::test]
async fn test_native_heading_forward_delete_newline(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ\n## Heading\nbody").await;
    cx.simulate_keystrokes("i delete escape");
    assert_eq!(cx.buffer_text(), "## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_delete_and_redo(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("d d u ctrl-r");
    assert_eq!(cx.buffer_text(), "## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_delete_with_other_fold(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nfold start\nfold end\nafter").await;
    cx.update_editor(|editor, window, cx| {
        editor.fold_ranges(
            vec![language::Point::new(2, 0)..language::Point::new(3, 8)],
            false,
            window,
            cx,
        );
    });
    cx.simulate_keystrokes("d d");
    assert_eq!(cx.buffer_text(), "## Heading\nfold start\nfold end\nafter");
}

#[gpui::test]
async fn test_native_heading_delete_before_wrapped_heading(cx: &mut gpui::TestAppContext) {
    let heading = "heading words ".repeat(30);
    let mut cx = markdown_context(cx, &format!("ˇabove\n## {heading}\nbody")).await;
    cx.update_editor(|editor, _, cx| {
        editor.set_soft_wrap();
        cx.notify();
    });
    cx.executor().run_until_parked();
    cx.update_editor(|editor, _, cx| {
        let snapshot = editor.display_snapshot(cx);
        assert!(
            snapshot
                .point_to_display_point(language::Point::new(2, 0), editor::Bias::Left)
                .row()
                .0
                > 2,
            "the heading must actually soft-wrap"
        );
    });
    cx.simulate_keystrokes("d d");
    assert_eq!(cx.buffer_text(), format!("## {heading}\nbody"));
}

#[gpui::test]
async fn test_native_heading_change_through_heading(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Remove\n## Keep\nbody").await;
    cx.simulate_keystrokes("2 c c n e w escape");
    assert_eq!(cx.buffer_text(), "new\n## Keep\nbody");
}

#[gpui::test]
async fn test_native_heading_yank_through_heading(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("2 y y shift-p");
    assert_eq!(
        cx.buffer_text(),
        "above\n## Heading\nabove\n## Heading\nbody"
    );
}

#[gpui::test]
async fn test_native_heading_search_yank_and_paste(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("/ H e a d i n g enter");
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text(), "above\nHeading\nbody");
    cx.simulate_keystrokes("y y p");
    assert_eq!(cx.buffer_text(), "above\n## Heading\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_search_delete_and_paste(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("/ H e a d i n g enter");
    cx.executor().run_until_parked();
    cx.simulate_keystrokes("d d shift-p");
    assert_eq!(cx.buffer_text(), "above\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_search_change_line(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("/ H e a d i n g enter");
    cx.executor().run_until_parked();
    cx.simulate_keystrokes("c c n e w escape");
    assert_eq!(cx.buffer_text(), "above\nnew\nbody");
}

#[gpui::test]
async fn test_native_heading_search_change_with_other_fold(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nfold start\nfold end\nafter").await;
    cx.update_editor(|editor, window, cx| {
        editor.fold_ranges(
            vec![language::Point::new(2, 0)..language::Point::new(3, 8)],
            false,
            window,
            cx,
        );
    });
    cx.simulate_keystrokes("/ H e a d i n g enter");
    cx.executor().run_until_parked();
    cx.simulate_keystrokes("c c n e w escape");
    assert_eq!(cx.buffer_text(), "above\nnew\nfold start\nfold end\nafter");
}

#[gpui::test]
async fn test_native_heading_unicode_and_inline_markup(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## **άλφα** мир 🌿\nbody").await;
    assert_eq!(cx.display_text(), "above\nάλφα мир 🌿\nbody");
    cx.simulate_keystrokes("d d");
    assert_eq!(cx.buffer_text(), "## **άλφα** мир 🌿\nbody");
    cx.simulate_keystrokes("u");
    assert_eq!(cx.buffer_text(), "above\n## **άλφα** мир 🌿\nbody");
}

#[gpui::test]
async fn test_native_heading_search_visual_yank(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("/ H e a d i n g enter");
    cx.executor().run_until_parked();
    cx.simulate_keystrokes("shift-v y p");
    assert_eq!(cx.buffer_text(), "above\n## Heading\n## Heading\nbody");
}

#[gpui::test]
async fn test_native_heading_search_visual_change(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇabove\n## Heading\nbody").await;
    cx.simulate_keystrokes("/ H e a d i n g enter");
    cx.executor().run_until_parked();
    cx.simulate_keystrokes("shift-v c n e w escape");
    assert_eq!(cx.buffer_text(), "above\nnew\nbody");
}

#[gpui::test]
async fn test_block_quote_delete_preceding_blank_line(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(
        cx,
        "Before\nˇ\n> Quoted paragraph\n>\n> Attribution\n\nAfter",
    )
    .await;
    cx.simulate_keystrokes("d d");
    assert_eq!(
        cx.buffer_text(),
        "Before\n> Quoted paragraph\n>\n> Attribution\n\nAfter"
    );
}

#[gpui::test]
async fn test_block_quote_enter_from_below(cx: &mut gpui::TestAppContext) {
    let text = "Before\n\n> text\n>\n>\n>\n> line\nˇ\nAfter";
    let mut cx = markdown_context(cx, text).await;
    for (keys, expected_row) in [
        ("k", 6),
        ("g k", 6),
        ("up", 6),
        ("2 k", 5),
        ("shift-v k", 6),
    ] {
        cx.set_state(text, Mode::Normal);
        cx.executor().run_until_parked();
        cx.simulate_keystrokes(keys);
        cx.executor().run_until_parked();
        let row = cx.update_editor(|editor, _, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            editor
                .selections
                .newest_anchor()
                .head()
                .to_point(&snapshot)
                .row
        });
        assert_eq!(
            row, expected_row,
            "motion {keys} must enter at the requested source row"
        );
    }
}

#[gpui::test]
async fn test_commonmark_quote_boundary_editing(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ").await;
    for quote in [
        ">",
        ">\n>\n>",
        "> text\n>",
        "> text\n> line",
        "> text\n>\n> line",
        "> text\n> \n> line",
        "> text\n>\n>\n>\n> line",
        "> text\n\n> line",
        "> text\n>> nested",
        "> text\n>>",
        "> text\n\n>",
        ">\n>text",
    ] {
        let original = format!("Before\n\n{quote}\n\nAfter");
        for (state, keys, expected_row) in [
            (format!("Before\nˇ\n{quote}\n\nAfter"), "j", 2),
            (
                format!("Before\n\n{quote}\nˇ\nAfter"),
                "k",
                1 + quote.lines().count() as u32,
            ),
        ] {
            cx.set_state(&state, Mode::Normal);
            cx.executor().run_until_parked();
            cx.simulate_keystrokes(keys);
            let row = cx.update_editor(|editor, _, cx| {
                editor
                    .selections
                    .newest_anchor()
                    .head()
                    .to_point(&editor.buffer().read(cx).snapshot(cx))
                    .row
            });
            assert_eq!(row, expected_row, "{keys} into {quote:?}");
            assert_eq!(cx.buffer_text(), original);
            cx.simulate_keystrokes(if keys == "j" { "k" } else { "j" });
            let row = cx.update_editor(|editor, _, cx| {
                editor
                    .selections
                    .newest_anchor()
                    .head()
                    .to_point(&editor.buffer().read(cx).snapshot(cx))
                    .row
            });
            assert_eq!(
                row,
                if keys == "j" {
                    1
                } else {
                    2 + quote.lines().count() as u32
                },
                "leave {quote:?}"
            );
            assert_eq!(cx.buffer_text(), original);
        }
        for (state, expected) in [
            (
                format!("Before\nˇ\n{quote}\n\nAfter"),
                format!("Before\n{quote}\n\nAfter"),
            ),
            (
                format!("Before\n\n{quote}\nˇ\nAfter"),
                format!("Before\n\n{quote}\nAfter"),
            ),
        ] {
            cx.set_state(&state, Mode::Normal);
            cx.executor().run_until_parked();
            cx.simulate_keystrokes("d d");
            assert_eq!(cx.buffer_text(), expected, "dd adjacent to {quote:?}");
            cx.simulate_keystrokes("u");
            assert_eq!(cx.buffer_text(), original, "undo beside {quote:?}");
        }
    }
}

#[gpui::test]
async fn test_quote_linewise_boundaries_preserve_source(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ").await;
    for quote in [">", "> first\n>\n> last", "> first\n>> nested"] {
        let state = format!("Before\nˇremove\n{quote}\n\nAfter");
        for (keys, replacement) in [("c c n e w escape", "new"), ("y y p", "remove\nremove")] {
            cx.set_state(&state, Mode::Normal);
            cx.executor().run_until_parked();
            cx.simulate_keystrokes(keys);
            assert_eq!(
                cx.buffer_text(),
                format!("Before\n{replacement}\n{quote}\n\nAfter"),
                "{keys} beside {quote:?}"
            );
        }
        cx.set_state(&state, Mode::Normal);
        cx.executor().run_until_parked();
        cx.simulate_keystrokes("shift-v d");
        assert_eq!(
            cx.buffer_text(),
            format!("Before\n{quote}\n\nAfter"),
            "visual-line delete beside {quote:?}"
        );
        cx.set_state(&state, Mode::Normal);
        cx.executor().run_until_parked();
        cx.simulate_keystrokes("2 d d");
        let remaining = quote
            .split_once('\n')
            .map_or(String::new(), |(_, rest)| format!("{rest}\n"));
        assert_eq!(
            cx.buffer_text(),
            format!("Before\n{remaining}\nAfter"),
            "counted delete beside {quote:?}"
        );
        cx.set_state(&state, Mode::Normal);
        cx.executor().run_until_parked();
        cx.simulate_keystrokes("j shift-v k d");
        assert_eq!(
            cx.buffer_text(),
            format!("Before\n{remaining}\nAfter"),
            "reversed visual-line delete beside {quote:?}"
        );
    }
}

#[gpui::test]
async fn test_closing_the_search_bar_renders_a_table_again(cx: &mut gpui::TestAppContext) {
    let text = "plain\n\n| a |\n| --- |\n| fig |\n\nend\n";
    let mut cx = markdown_context(cx, &format!("ˇ{text}")).await;
    cx.disable_vim();
    assert!(!cx.display_text().contains("| fig |"));

    for _ in 0..2 {
        cx.dispatch_action(search::buffer_search::Deploy::find());
        cx.executor().run_until_parked();
        cx.simulate_input("fig");
        cx.executor().run_until_parked();
        assert!(cx.display_text().contains("| fig |"));

        cx.dispatch_action(search::buffer_search::Dismiss);
        cx.executor().run_until_parked();
        assert!(!cx.display_text().contains("| fig |"));
    }

    cx.simulate_input("X");
    cx.executor().run_until_parked();
    assert_eq!(cx.buffer_text(), text.replace("fig", "X"));
}

#[gpui::test]
async fn test_editing_a_table_after_searching_in_it(cx: &mut gpui::TestAppContext) {
    let text = "plain\n\n| a |\n| --- |\n| fig |\n\nend\n";
    let mut cx = markdown_context(cx, &format!("ˇ{text}")).await;
    for (keys, expected) in [("x", "ig"), ("d w", "|"), ("c i w X", "X")] {
        cx.set_state(&format!("ˇ{text}"), Mode::Normal);
        cx.simulate_keystrokes("/ f i g enter escape");
        cx.executor().run_until_parked();
        assert!(!cx.display_text().contains("| fig |"), "{keys:?}");

        cx.simulate_keystrokes(keys);
        cx.executor().run_until_parked();
        let replaced = if keys == "d w" { "fig |" } else { "fig" };
        assert_eq!(
            cx.buffer_text(),
            text.replace(replaced, expected),
            "{keys:?}"
        );
    }
}

fn set_live_preview(cx: &mut VimTestContext, enabled: bool) {
    cx.update(|_, cx| {
        gpui::UpdateGlobal::update_global(cx, |store: &mut settings::SettingsStore, cx| {
            store.update_user_settings(cx, |settings| {
                settings
                    .markdown_live_preview
                    .get_or_insert_default()
                    .enabled = Some(enabled);
            })
        })
    });
}

/// What `keys` does with the cursor at `offset`: the text, and what was copied.
fn result_of_keys(
    cx: &mut VimTestContext,
    text: &str,
    offset: usize,
    keys: &str,
    rendered: bool,
) -> (String, Option<String>) {
    cx.set_state(&format!("{text}ˇ"), Mode::Normal);
    cx.update_editor(|editor, window, cx| {
        let offset = editor::MultiBufferOffset(offset);
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([offset..offset])
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.display_text().contains("fig"), !rendered);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("copied".into()));
    cx.simulate_keystrokes(keys);
    cx.simulate_keystrokes("escape");
    cx.executor().run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    (cx.buffer_text(), copied)
}

#[gpui::test]
async fn test_editing_characters_in_a_rendered_block(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ").await;
    let commands = [
        "x",
        "3 x",
        "shift-x",
        "s X",
        "r X",
        "shift-r X Y",
        "~",
        "ctrl-a",
        "a X",
        "shift-i X",
        "shift-a X",
        "d w",
        "d e",
        "d b",
        "d $",
        "d 0",
        "d l",
        "d t |",
        "d f |",
        "d }",
        "d {",
        "shift-d",
        "d i w",
        "d a w",
        "d i (",
        "c w X",
        "c i w X",
        "shift-c X",
        "g ~ w",
        "g u w",
        "g shift-u i w",
        "y w",
        "y i w",
        "y s i w )",
        "d s )",
        "c s ) ]",
        "v d",
        "v e d",
        "v i w d",
        "v r X",
        "v ~",
        "v e c X",
        "v e y",
        "v i w p",
        "ctrl-v d",
        "shift-j",
        "g shift-j",
        "g q q",
        "x .",
        "d w u",
    ];
    let table = "plain\n\n| a | b |\n| --- | --- |\n| fig | (2) |\n| date | -3 |\n\nend word\n";
    let image = "plain\n\n![a fig](missing.png)\n\nend word\n";
    for (text, commands) in [(table, &commands[..]), (image, &["x", "d w", "c w X"][..])] {
        let start = "plain\n\n".len();
        let word = text.find("fig").expect("in the text");
        let [expected, results] = [false, true].map(|rendered| {
            set_live_preview(&mut cx, rendered);
            let mut results = Vec::new();
            for offset in [start, word] {
                for keys in commands {
                    let result = result_of_keys(&mut cx, text, offset, keys, rendered);
                    results.push((offset, *keys, result));
                }
            }
            results
        });
        for (result, expected) in results.iter().zip(&expected) {
            assert_eq!(result, expected, "in {text:?}");
        }
    }
}

#[gpui::test]
async fn test_line_commands_take_a_whole_rendered_table(cx: &mut gpui::TestAppContext) {
    let mut cx = markdown_context(cx, "ˇ").await;
    let text = "plain\n\n| a |\n| --- |\n| fig |\n\nend\n";
    let offset = text.find("fig").expect("in the text");
    for (keys, expected) in [
        ("d d", "plain\n\n\n\nend\n"),
        ("shift-v d", "plain\n\n\n\nend\n"),
        ("c c X", "plain\n\nX\n\nend\n"),
    ] {
        let (result, _) = result_of_keys(&mut cx, text, offset, keys, true);
        assert_eq!(result, expected, "{keys:?}");
    }
}
