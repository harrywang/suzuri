//! Text a cell has produced, shown in a read-only editor, so that long output stays fast
//! and can be selected and copied.

use std::ops::Range;
use std::time::{Duration, Instant};

use editor::{
    Editor, EditorElement, EditorEvent, EditorMode, EditorStyle, HighlightKey, MultiBuffer,
    SizingBehavior,
};
use gpui::{Entity, EventEmitter, HighlightStyle, Task, prelude::*, relative};
use language::{Buffer, language_settings::SoftWrap};
use settings::Settings as _;
use terminal_view::terminal_element::convert_color;
use theme::GlobalTheme;
use theme_settings::ThemeSettings;
use ui::prelude::*;

use super::stream_text::{StreamText, Style};
use crate::{outputs::plain, repl_settings::ReplSettings};

/// Output with more lines than this scrolls in a box, unless it is expanded.
const MAX_LINES: usize = 30;
/// How often text that keeps coming is brought on screen. A progress bar can print
/// thousands of times a second.
const REFRESH_INTERVAL: Duration = Duration::from_millis(100);
/// Lines at the end that later text may still print over. Those above are not looked at
/// again, unless they are in fact printed over.
const UNSETTLED_LINES: usize = 50;

pub(super) enum TextOutputEvent {
    Focused,
}

pub(super) struct TextOutput {
    stream: StreamText,
    editor: Entity<Editor>,
    buffer: Entity<Buffer>,
    settled: Settled,
    colors: Vec<ColoredRange>,
    foreground_keys: usize,
    background_keys: usize,
    line_count: usize,
    expanded: bool,
    has_scrollbar: bool,
    last_refresh: Option<Instant>,
    refresh_delay: Duration,
    refresh: Option<Task<()>>,
}

/// How far the text has been brought on screen for good.
#[derive(Default)]
struct Settled {
    /// The position in the printed text, which has escape sequences.
    printed: usize,
    /// The same position in the editor's text, which has none.
    shown: usize,
    style: Style,
}

struct ColoredRange {
    range: Range<usize>,
    color: terminal::Color,
    is_background: bool,
}

impl EventEmitter<TextOutputEvent> for TextOutput {}

impl TextOutput {
    pub(super) fn new(text: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let buffer = cx.new(|cx| Buffer::local("", cx));
        let multi_buffer = cx.new(|cx| MultiBuffer::singleton(buffer.clone(), cx));
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(
                EditorMode::Full {
                    scale_ui_elements_with_buffer_font_size: false,
                    show_active_line_background: false,
                    sizing_behavior: SizingBehavior::SizeByContent,
                },
                multi_buffer,
                None,
                window,
                cx,
            );
            editor.set_read_only(true);
            editor.set_soft_wrap_mode(SoftWrap::None, cx);
            editor.set_show_gutter(false, cx);
            editor.set_show_indent_guides(false, cx);
            editor.set_show_wrap_guides(false, cx);
            editor.disable_mouse_wheel_zoom();
            editor.hide_minimap_by_default(window, cx);
            editor.set_show_vertical_scrollbar(false, cx);
            editor
        });
        cx.subscribe(&editor, |_, _, event, cx| {
            if let EditorEvent::Focused = event {
                cx.emit(TextOutputEvent::Focused);
            }
        })
        .detach();
        cx.observe_global::<GlobalTheme>(Self::apply_colors)
            .detach();

        let mut this = Self {
            stream: StreamText::default(),
            editor,
            buffer,
            settled: Settled::default(),
            colors: Vec::new(),
            foreground_keys: 0,
            background_keys: 0,
            line_count: 1,
            expanded: false,
            has_scrollbar: false,
            last_refresh: None,
            refresh_delay: REFRESH_INTERVAL,
            refresh: None,
        };
        if !text.is_empty() {
            this.stream.push(text);
            this.refresh(cx);
        }
        this
    }

    /// The text as it is saved: with its colors, and without what was printed over.
    pub(super) fn text(&self) -> &str {
        self.stream.as_str()
    }

    pub(super) fn push(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.stream.push(text);
        if self.refresh.is_some() {
            return;
        }
        let elapsed = self
            .last_refresh
            .map(|last_refresh| cx.background_executor().now().duration_since(last_refresh));
        let wait = elapsed.map_or(Duration::ZERO, |elapsed| {
            self.refresh_delay.saturating_sub(elapsed)
        });
        if wait.is_zero() {
            self.refresh_and_follow(window, cx);
            return;
        }
        self.refresh = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update_in(cx, |this, window, cx| {
                this.refresh = None;
                this.refresh_and_follow(window, cx);
            })
            .ok();
        }));
    }

    /// Keeps the end in view while text is added, unless the reader has scrolled away.
    fn refresh_and_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let position = self
            .editor
            .update(cx, |editor, cx| editor.scroll_position(cx));
        let was_at_end = position.y + 1. >= self.line_count.saturating_sub(max_lines(cx)) as f64;
        self.refresh(cx);
        let end = self.line_count.saturating_sub(max_lines(cx)) as f64;
        if was_at_end && self.is_boxed(cx) && end > 0. {
            self.editor.update(cx, |editor, cx| {
                editor.set_scroll_position(gpui::point(position.x, end), window, cx)
            });
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let start = Instant::now();
        if let Some(changed_from) = self.stream.take_changed_from()
            && changed_from < self.settled.printed
        {
            self.settled = Settled::default();
        }

        let printed = self.stream.as_str();
        let unsettled = printed.get(self.settled.printed..).unwrap_or_default();
        let parsed =
            terminal::parse_ansi_text((self.settled.style.sequence() + unsettled).as_bytes());
        let shown = parsed.text.strip_suffix('\n').unwrap_or(&parsed.text);

        let first = self.settled.shown;
        self.buffer.update(cx, |buffer, cx| {
            let current = buffer
                .text_for_range(first.min(buffer.len())..buffer.len())
                .collect::<String>();
            // Only what differs is edited, since the buffer remembers all it ever held.
            let same_start = common_prefix_len(&current, shown);
            if same_start < current.len() || same_start < shown.len() {
                let range = first + same_start..first + current.len();
                buffer.edit([(range, &shown[same_start..])], None, cx);
            }
        });

        self.colors.retain_mut(|colored| {
            colored.range.end = colored.range.end.min(first);
            !colored.range.is_empty()
        });
        let foreground = parsed
            .foreground_spans
            .into_iter()
            .map(|span| (span, false));
        let background = parsed.background_spans.into_iter().map(|span| (span, true));
        self.colors.extend(foreground.chain(background).filter_map(
            |((range, color), is_background)| {
                let range =
                    first + range.start.min(shown.len())..first + range.end.min(shown.len());
                (!range.is_empty()).then_some(ColoredRange {
                    range,
                    color: color?,
                    is_background,
                })
            },
        ));

        if let Some((index, _)) = unsettled.rmatch_indices('\n').nth(UNSETTLED_LINES) {
            let newly_settled = &unsettled[..index + 1];
            self.settled.shown += terminal::parse_ansi_text(newly_settled.as_bytes())
                .text
                .len();
            self.settled.style.advance(newly_settled);
            self.settled.printed += newly_settled.len();
        }

        self.line_count = self.buffer.read(cx).max_point().row as usize + 1;
        self.apply_colors(cx);
        // Very long or colorful output takes at most a tenth of the time.
        self.refresh_delay = REFRESH_INTERVAL.max(start.elapsed() * 10);
        self.last_refresh = Some(cx.background_executor().now());
        cx.notify();
    }

    fn apply_colors(&mut self, cx: &mut Context<Self>) {
        if self.colors.is_empty() && self.foreground_keys == 0 && self.background_keys == 0 {
            return;
        }
        let snapshot = self.buffer.read(cx).snapshot();
        let mut foreground: Vec<(terminal::Color, Vec<Range<usize>>)> = Vec::new();
        let mut background: Vec<(terminal::Color, Vec<Range<usize>>)> = Vec::new();
        for colored in &self.colors {
            let groups = if colored.is_background {
                &mut background
            } else {
                &mut foreground
            };
            match groups.iter_mut().find(|(color, _)| *color == colored.color) {
                Some((_, ranges)) => ranges.push(colored.range.clone()),
                None => groups.push((colored.color, vec![colored.range.clone()])),
            }
        }

        let (old_foreground, old_background) = (self.foreground_keys, self.background_keys);
        self.foreground_keys = foreground.len();
        self.background_keys = background.len();
        self.editor.update(cx, |editor, cx| {
            let multi_buffer = editor.buffer().read(cx).snapshot(cx);
            let anchors = |ranges: Vec<Range<usize>>| {
                ranges
                    .into_iter()
                    .map(|range| {
                        let end = range.end.min(snapshot.len());
                        multi_buffer.anchor_after(editor::MultiBufferOffset(range.start.min(end)))
                            ..multi_buffer.anchor_before(editor::MultiBufferOffset(end))
                    })
                    .collect::<Vec<_>>()
            };
            for index in foreground.len()..old_foreground {
                editor.clear_highlights(HighlightKey::ConsoleAnsiHighlight(index), cx);
            }
            for index in background.len()..old_background {
                editor.clear_background_highlights(HighlightKey::ConsoleAnsiHighlight(index), cx);
            }
            for (index, (color, ranges)) in foreground.into_iter().enumerate() {
                let style = HighlightStyle {
                    color: Some(convert_color(&color, cx.theme())),
                    ..Default::default()
                };
                editor.highlight_text(
                    HighlightKey::ConsoleAnsiHighlight(index),
                    anchors(ranges),
                    style,
                    cx,
                );
            }
            for (index, (color, ranges)) in background.into_iter().enumerate() {
                editor.highlight_background(
                    HighlightKey::ConsoleAnsiHighlight(index),
                    &anchors(ranges),
                    move |_, theme| convert_color(&color, theme),
                    cx,
                );
            }
        });
    }

    fn is_boxed(&self, cx: &App) -> bool {
        !self.expanded && self.line_count > max_lines(cx)
    }

    fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.expanded = !self.expanded;
        cx.notify();
    }
}

fn max_lines(cx: &App) -> usize {
    match ReplSettings::get_global(cx).output_max_height_lines {
        0 => MAX_LINES,
        lines => lines,
    }
}

fn common_prefix_len(left: &str, right: &str) -> usize {
    left.chars()
        .zip(right.chars())
        .take_while(|(left, right)| left == right)
        .map(|(character, _)| character.len_utf8())
        .sum()
}

impl Render for TextOutput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_boxed = self.is_boxed(cx);
        let max_lines = max_lines(cx);
        let scrollbar_changed = std::mem::replace(&mut self.has_scrollbar, is_boxed) != is_boxed;
        self.editor.update(cx, |editor, cx| {
            if scrollbar_changed {
                editor.set_show_vertical_scrollbar(is_boxed, cx);
            }
            editor.set_mode(EditorMode::Full {
                scale_ui_elements_with_buffer_font_size: false,
                show_active_line_background: false,
                sizing_behavior: if is_boxed {
                    SizingBehavior::ExcludeOverscrollMargin
                } else {
                    SizingBehavior::SizeByContent
                },
            });
        });
        let settings = ThemeSettings::get_global(cx);
        // An editor's own style would paint a background over that of the selected cell.
        let style = EditorStyle {
            background: cx.theme().system().transparent,
            local_player: cx.theme().players().local(),
            text: gpui::TextStyle {
                color: cx.theme().colors().editor_foreground,
                line_height: relative(settings.line_height()),
                background_color: None,
                ..plain::text_style(window, cx)
            },
            scrollbar_width: ui::EDITOR_SCROLLBAR_WIDTH,
            syntax: cx.theme().syntax().clone(),
            status: cx.theme().status().clone(),
            ..Default::default()
        };
        // Rounded as the editor rounds it, or the box shows a sliver of one more line.
        let line_height = style.text.line_height_in_pixels(window.rem_size());
        let label = if self.expanded {
            "Show less".to_string()
        } else {
            format!("Show all {} lines", self.line_count)
        };

        v_flex()
            .w_full()
            .child(
                div()
                    .w_full()
                    .when(is_boxed, |this| {
                        this.h(line_height * max_lines as f32)
                            .border_1()
                            .border_color(cx.theme().colors().border_variant)
                    })
                    .child(EditorElement::new(&self.editor, style)),
            )
            .when(self.line_count > max_lines, |this| {
                this.child(
                    h_flex().child(
                        Button::new("toggle-expanded", label)
                            .label_size(LabelSize::Small)
                            .color(Color::Muted)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_expanded(cx))),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use settings::SettingsStore;

    fn open<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<TextOutput>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        cx.add_window_view(|window, cx| TextOutput::new(text, window, cx))
    }

    fn push(output: &Entity<TextOutput>, text: &str, cx: &mut VisualTestContext) {
        output.update_in(cx, |output, window, cx| output.push(text, window, cx));
    }

    fn wait_for_refresh(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
    }

    fn shown(output: &Entity<TextOutput>, cx: &mut VisualTestContext) -> String {
        output.read_with(cx, |output, cx| output.buffer.read(cx).text())
    }

    fn colored(output: &Entity<TextOutput>, cx: &mut VisualTestContext) -> Vec<String> {
        output.read_with(cx, |output, cx| {
            let text = output.buffer.read(cx).text();
            let colors = output.colors.iter();
            colors
                .map(|colored| text[colored.range.clone()].to_string())
                .collect()
        })
    }

    #[gpui::test]
    fn test_added_text_looks_as_if_shown_at_once(cx: &mut TestAppContext) {
        let mut chunks = Vec::new();
        for epoch in 0..70 {
            chunks.push(format!("\x1b[1mepoch {epoch}\x1b[0m é中\n"));
            for step in 0..4 {
                chunks.push(format!("\r\x1b[32m{step}/3\x1b[0m"));
            }
            chunks.push("\n".to_string());
            if epoch % 30 == 29 {
                chunks.push("\x1b[70A\rup\x1b[70B\r".to_string());
            }
        }
        let (at_once, cx) = open(&chunks.concat(), cx);
        let added = cx.update(|window, cx| cx.new(|cx| TextOutput::new("", window, cx)));
        for chunk in &chunks {
            push(&added, chunk, cx);
            wait_for_refresh(cx);
        }

        let text = shown(&at_once, cx);
        assert!(text.starts_with("upoch 0 é中\n3/3\nepoch 1 é中\n3/3\n"));
        assert_eq!(shown(&added, cx), text);
        // The same places are colored, though one of them may be in several pieces.
        assert_eq!(colored(&added, cx).concat(), colored(&at_once, cx).concat());
        assert!(colored(&at_once, cx).iter().all(|text| text == "3/3"));
        added.read_with(cx, |added, _| assert!(added.settled.printed > 0));
    }

    #[gpui::test]
    fn test_text_that_keeps_coming_is_shown_at_intervals(cx: &mut TestAppContext) {
        let (output, cx) = open("start\n", cx);
        push(&output, "\r1/9", cx);
        assert_eq!(shown(&output, cx), "start");
        push(&output, "\r9/9", cx);
        assert_eq!(shown(&output, cx), "start");
        wait_for_refresh(cx);
        assert_eq!(shown(&output, cx), "start\n9/9");
    }

    #[gpui::test]
    fn test_long_output_is_boxed_and_follows_its_end(cx: &mut TestAppContext) {
        let lines = |range: Range<usize>| {
            range
                .map(|line| format!("line {line}\n"))
                .collect::<String>()
        };
        let (opened, cx) = open(&lines(0..100), cx);
        let top = |output: &Entity<TextOutput>, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            output.update(cx, |output, cx| {
                output
                    .editor
                    .update(cx, |editor, cx| editor.scroll_position(cx).y)
            })
        };
        // Opened from a file it starts at the top, and while printing at the end.
        assert_eq!(top(&opened, cx), 0.);
        let output = cx.update(|window, cx| cx.new(|cx| TextOutput::new("", window, cx)));
        push(&output, &lines(0..30), cx);
        assert_eq!(top(&output, cx), 0.);
        output.read_with(cx, |output, cx| assert!(!output.is_boxed(cx)));
        push(&output, &lines(30..100), cx);
        wait_for_refresh(cx);
        output.read_with(cx, |output, cx| assert!(output.is_boxed(cx)));
        assert_eq!(top(&output, cx), 70.);

        output.update_in(cx, |output, window, cx| {
            output.editor.update(cx, |editor, cx| {
                editor.set_scroll_position(gpui::point(0., 5.), window, cx)
            })
        });
        push(&output, &lines(100..200), cx);
        wait_for_refresh(cx);
        assert_eq!(top(&output, cx), 5.);

        output.update(cx, |output, cx| output.toggle_expanded(cx));
        output.read_with(cx, |output, cx| assert!(!output.is_boxed(cx)));
    }

    #[gpui::test]
    fn test_output_can_be_selected_but_not_edited(cx: &mut TestAppContext) {
        let (output, cx) = open("one\ntwo\n", cx);
        let editor = output.read_with(cx, |output, _| output.editor.clone());
        editor.update_in(cx, |editor, window, cx| {
            window.focus(&gpui::Focusable::focus_handle(editor, cx), cx);
            editor.select_all(&Default::default(), window, cx);
            editor.insert("x", window, cx);
            editor.backspace(&Default::default(), window, cx);
        });
        assert_eq!(shown(&output, cx), "one\ntwo");
        cx.run_until_parked();
        cx.dispatch_action(editor::actions::Copy);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("one\ntwo"));
    }

    #[gpui::test]
    fn test_wide_output_scrolls_sideways(cx: &mut TestAppContext) {
        let (output, cx) = open(&"wide ".repeat(1000), cx);
        cx.run_until_parked();
        let scroll = |x: f32, y: f32, cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(gpui::px(20.), gpui::px(5.)),
                delta: gpui::ScrollDelta::Lines(gpui::point(x, y)),
                ..Default::default()
            });
            cx.run_until_parked();
            output.update(cx, |output, cx| {
                output
                    .editor
                    .update(cx, |editor, cx| editor.scroll_position(cx))
            })
        };
        assert_eq!(scroll(0., -3., cx), gpui::point(0., 0.));
        assert_eq!(scroll(-3., 0., cx), gpui::point(3., 0.));
    }
}
