//! A code cell's outputs: how the kernel's messages change them, how they are drawn, and
//! what is saved.

use gpui::{AnyElement, Entity, FontWeight, prelude::*};
use jupyter_protocol::{JupyterMessage, JupyterMessageContent, Media, MediaType, Stdio};
use nbformat::v4::{DisplayData, ErrorOutput, ExecuteResult, MultilineString};
use settings::Settings as _;
use ui::prelude::*;

use super::text_output::{TextOutput, TextOutputEvent};
use super::wide_table::scroll_wide_tables;
use super::{CellEvent, CodeCell, KERNEL_ERROR_NAME, KERNEL_ERROR_VALUE};
use crate::outputs::{Output, plain, rank_mime_type};
use crate::repl_settings::ReplSettings;

/// A rendered output paired with the notebook representation it was built from.
///
/// [`Output`] renders only the richest mime type in a bundle and drops the rest,
/// and images, tables and HTML have no path back to nbformat at all, so saving
/// has to write this retained copy rather than re-derive one from what is on
/// screen. Keeping the two together means an output cannot be rendered without
/// also being saveable.
pub(in crate::notebook) struct CellOutput {
    view: OutputView,
    serialized: nbformat::v4::Output,
    /// The name by which the kernel can replace this output later.
    display_id: Option<String>,
    /// Whether text was printed to this output since the notebook was opened. What is
    /// saved is then the view's text. Until then it is the file's, unchanged.
    is_printed: bool,
}

enum OutputView {
    Text(Entity<TextOutput>),
    Error {
        name: String,
        value: String,
        traceback: Entity<TextOutput>,
    },
    Rich(Output),
}

impl OutputView {
    fn text(text: &str, window: &mut Window, cx: &mut Context<CodeCell>) -> Entity<TextOutput> {
        let view = cx.new(|cx| TextOutput::new(text, window, cx));
        cx.subscribe(&view, |cell, _, event, cx| match event {
            TextOutputEvent::Focused => cx.emit(CellEvent::FocusedIn(cell.id.clone())),
        })
        .detach();
        view
    }

    fn media(data: &Media, window: &mut Window, cx: &mut Context<CodeCell>) -> Self {
        match data.richest(rank_mime_type) {
            Some(MediaType::Plain(text)) => Self::Text(Self::text(text, window, cx)),
            _ => Self::Rich(Output::new(data, None, window, cx)),
        }
    }

    fn render(&self, index: usize, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        match self {
            Self::Text(text) => Some(text.clone().into_any_element()),
            Self::Error {
                name,
                value,
                traceback,
            } => {
                let padding = window.line_height() / 2.;
                Some(
                    v_flex()
                        .gap_3()
                        .child(
                            h_flex()
                                .font_buffer(cx)
                                .child(
                                    Label::new(format!("{name}: "))
                                        .color(Color::Error)
                                        .weight(FontWeight::BOLD),
                                )
                                .child(Label::new(value.clone()).weight(FontWeight::BOLD)),
                        )
                        .child(
                            div()
                                .w_full()
                                .p(padding)
                                .border_l_1()
                                .border_color(cx.theme().status().error_border)
                                .child(traceback.clone()),
                        )
                        .into_any_element(),
                )
            }
            Self::Rich(output) => {
                let max_width = plain::max_width_for_columns(
                    ReplSettings::get_global(cx).max_columns,
                    window,
                    cx,
                );
                // Text limits its own height, by the same setting.
                let max_height = match ReplSettings::get_global(cx).output_max_height_lines {
                    0 => None,
                    lines => Some(window.line_height() * lines as f32),
                };
                let mut content = output.content(window, cx);
                if let (Output::Markdown { content: view, .. }, Some(element)) =
                    (output, content.take())
                {
                    let source = view.read(cx).source(cx);
                    let id = ("table", view.entity_id());
                    content = Some(scroll_wide_tables(id, source, element, window, cx));
                }
                Some(
                    div()
                        .id(("rich-output", index))
                        .w_full()
                        .when_some(max_width, |this, max_width| {
                            this.max_w(max_width).overflow_x_scroll()
                        })
                        .when_some(max_height, |this, max_height| {
                            this.max_h(max_height).overflow_y_scroll()
                        })
                        .children(content)
                        .into_any_element(),
                )
            }
        }
    }
}

impl CellOutput {
    pub(in crate::notebook) fn from_nbformat(
        output: &nbformat::v4::Output,
        window: &mut Window,
        cx: &mut Context<CodeCell>,
    ) -> Self {
        let view = match output {
            nbformat::v4::Output::Stream { text, .. } => {
                OutputView::Text(OutputView::text(&text.0, window, cx))
            }
            nbformat::v4::Output::DisplayData(DisplayData { data, .. })
            | nbformat::v4::Output::ExecuteResult(ExecuteResult { data, .. }) => {
                OutputView::media(data, window, cx)
            }
            nbformat::v4::Output::Error(error) => OutputView::Error {
                name: error.ename.clone(),
                value: error.evalue.clone(),
                traceback: OutputView::text(&error.traceback.join("\n"), window, cx),
            },
        };
        Self {
            view,
            serialized: output.clone(),
            display_id: None,
            is_printed: false,
        }
    }

    pub(super) fn to_nbformat(&self, cx: &App) -> nbformat::v4::Output {
        match (&self.view, &self.serialized) {
            (OutputView::Text(view), nbformat::v4::Output::Stream { name, .. })
                if self.is_printed =>
            {
                nbformat::v4::Output::Stream {
                    name: name.clone(),
                    text: MultilineString(view.read(cx).text().to_string()),
                }
            }
            (_, serialized) => serialized.clone(),
        }
    }

    pub(super) fn render(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.view.render(index, window, cx)
    }
}

impl CodeCell {
    /// Applies a message that adds, extends or clears outputs.
    pub(super) fn handle_output_message(
        &mut self,
        message: &JupyterMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (output, display_id) = match &message.content {
            JupyterMessageContent::StreamContent(stream) => {
                let name = match stream.name {
                    Stdio::Stdout => "stdout",
                    Stdio::Stderr => "stderr",
                };
                self.print(name, &stream.text, window, cx);
                return;
            }
            JupyterMessageContent::ClearOutput(clear) => {
                self.clear_before_next_output = clear.wait;
                if !clear.wait {
                    self.outputs.clear();
                }
                return;
            }
            JupyterMessageContent::DisplayData(display) => (
                nbformat::v4::Output::DisplayData(DisplayData {
                    data: display.data.clone(),
                    metadata: display.metadata.clone(),
                }),
                display
                    .transient
                    .as_ref()
                    .and_then(|transient| transient.display_id.clone()),
            ),
            JupyterMessageContent::ExecuteResult(result) => (
                nbformat::v4::Output::ExecuteResult(ExecuteResult {
                    execution_count: result.execution_count,
                    data: result.data.clone(),
                    metadata: result.metadata.clone(),
                }),
                result
                    .transient
                    .as_ref()
                    .and_then(|transient| transient.display_id.clone()),
            ),
            JupyterMessageContent::ErrorOutput(error) => (
                nbformat::v4::Output::Error(ErrorOutput {
                    ename: error.ename.clone(),
                    evalue: error.evalue.clone(),
                    traceback: error.traceback.clone(),
                }),
                None,
            ),
            _ => return,
        };
        self.clear_if_awaited();
        let mut output = CellOutput::from_nbformat(&output, window, cx);
        output.display_id = display_id;
        self.outputs.push(output);
    }

    /// Text goes on from the last output when that is the same stream.
    fn print(&mut self, stream: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_if_awaited();
        if let Some(CellOutput {
            view: OutputView::Text(view),
            serialized: nbformat::v4::Output::Stream { name, .. },
            is_printed,
            ..
        }) = self.outputs.last_mut()
            && name == stream
        {
            *is_printed = true;
            view.update(cx, |view, cx| view.push(text, window, cx));
            return;
        }
        let view = OutputView::text("", window, cx);
        view.update(cx, |view, cx| view.push(text, window, cx));
        self.outputs.push(CellOutput {
            view: OutputView::Text(view),
            serialized: nbformat::v4::Output::Stream {
                name: stream.to_string(),
                text: MultilineString(String::new()),
            },
            display_id: None,
            is_printed: true,
        });
    }

    /// `clear_output(wait=True)` keeps the old output until there is a new one, so that an
    /// animation does not flicker.
    fn clear_if_awaited(&mut self) {
        if std::mem::take(&mut self.clear_before_next_output) {
            self.outputs.clear();
        }
    }

    /// Replaces the outputs shown under this name, and returns whether there were any.
    pub(in crate::notebook) fn update_display(
        &mut self,
        display_id: &str,
        data: &Media,
        metadata: &serde_json::Map<String, serde_json::Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut updated = false;
        for output in &mut self.outputs {
            if output.display_id.as_deref() != Some(display_id) {
                continue;
            }
            match &mut output.serialized {
                nbformat::v4::Output::DisplayData(display) => {
                    display.data = data.clone();
                    display.metadata = metadata.clone();
                }
                nbformat::v4::Output::ExecuteResult(result) => {
                    result.data = data.clone();
                    result.metadata = metadata.clone();
                }
                _ => continue,
            }
            output.view = OutputView::media(data, window, cx);
            updated = true;
        }
        if updated {
            cx.notify();
        }
        updated
    }

    pub(super) fn push_kernel_error(
        &mut self,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = nbformat::v4::Output::Error(ErrorOutput {
            ename: KERNEL_ERROR_NAME.to_string(),
            evalue: KERNEL_ERROR_VALUE.to_string(),
            traceback: message.lines().map(|line| line.to_string()).collect(),
        });
        self.outputs
            .push(CellOutput::from_nbformat(&error, window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, TestAppContext, VisualTestContext};
    use jupyter_protocol::{ClearOutput, StreamContent, Transient};
    use serde_json::json;
    use settings::SettingsStore;
    use std::sync::Arc;

    fn open(
        outputs: serde_json::Value,
        cx: &mut TestAppContext,
    ) -> (Entity<CodeCell>, &mut VisualTestContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        let cell = serde_json::from_value(json!({
            "cell_type": "code", "id": "cell", "metadata": {}, "execution_count": null,
            "source": [], "outputs": outputs,
        }))
        .unwrap();
        let languages = Arc::new(language::LanguageRegistry::test(cx.executor()));
        let cx = cx.add_empty_window();
        let cell = cx.update(|window, cx| {
            let language = futures::FutureExt::shared(gpui::Task::ready(None));
            super::super::Cell::load(&cell, &languages, language, window, cx)
        });
        match cell {
            super::super::Cell::Code(cell) => (cell, cx),
            _ => panic!("expected a code cell"),
        }
    }

    fn receive(
        cell: &Entity<CodeCell>,
        message: impl Into<JupyterMessage>,
        cx: &mut VisualTestContext,
    ) {
        let message = message.into();
        cell.update_in(cx, |cell, window, cx| {
            cell.handle_message(&message, window, cx)
        });
    }

    fn display(text: &str, display_id: Option<&str>) -> jupyter_protocol::DisplayData {
        let mut display =
            jupyter_protocol::DisplayData::new(Media::new(vec![MediaType::Plain(text.into())]));
        display.transient = display_id.map(|display_id| Transient {
            display_id: Some(display_id.to_string()),
        });
        display
    }

    fn saved(cell: &Entity<CodeCell>, cx: &mut VisualTestContext) -> serde_json::Value {
        cell.read_with(cx, |cell, cx| {
            serde_json::to_value(cell.outputs_to_nbformat(cx)).unwrap()
        })
    }

    fn stream(name: &str, lines: &[&str]) -> serde_json::Value {
        json!({"output_type": "stream", "name": name, "text": lines})
    }

    #[gpui::test]
    fn test_printed_text_goes_on_from_the_same_stream(cx: &mut TestAppContext) {
        let (cell, cx) = open(json!([]), cx);
        receive(&cell, StreamContent::stdout("one\n"), cx);
        receive(&cell, StreamContent::stdout("two\n"), cx);
        for step in 0..=20 {
            receive(&cell, StreamContent::stderr(&format!("\r{step}/20")), cx);
        }
        receive(&cell, StreamContent::stdout("done"), cx);
        assert_eq!(
            saved(&cell, cx),
            json!([
                stream("stdout", &["one\n", "two\n"]),
                stream("stderr", &["20/20"]),
                stream("stdout", &["done"]),
            ])
        );
    }

    #[gpui::test]
    fn test_clearing_waits_for_the_next_output(cx: &mut TestAppContext) {
        let (cell, cx) = open(json!([]), cx);
        let count = |cell: &Entity<CodeCell>, cx: &mut VisualTestContext| {
            cell.read_with(cx, |cell, _| cell.outputs.len())
        };
        receive(&cell, StreamContent::stdout("one"), cx);
        receive(&cell, display("chart 1", None), cx);
        receive(&cell, ClearOutput { wait: true }, cx);
        assert_eq!(count(&cell, cx), 2);
        receive(&cell, StreamContent::stdout("two"), cx);
        assert_eq!(saved(&cell, cx), json!([stream("stdout", &["two"])]));

        receive(&cell, ClearOutput { wait: false }, cx);
        assert_eq!(count(&cell, cx), 0);

        // A run that asked to clear and then showed nothing does not affect the next one.
        receive(&cell, StreamContent::stdout("three"), cx);
        receive(&cell, ClearOutput { wait: true }, cx);
        cell.update(cx, |cell, _| cell.clear_outputs());
        receive(&cell, StreamContent::stdout("four"), cx);
        receive(&cell, StreamContent::stderr("five"), cx);
        assert_eq!(count(&cell, cx), 2);
    }

    #[gpui::test]
    fn test_a_named_output_is_replaced_in_place(cx: &mut TestAppContext) {
        let (cell, cx) = open(json!([]), cx);
        receive(&cell, display("chart 1", Some("chart")), cx);
        receive(&cell, display("other", None), cx);
        let mut update = |display_id: &str| {
            let data = Media::new(vec![MediaType::Plain("chart 2".into())]);
            cell.update_in(cx, |cell, window, cx| {
                cell.update_display(display_id, &data, &Default::default(), window, cx)
            })
        };
        assert!(!update("unknown"));
        assert!(update("chart"));
        let outputs = saved(&cell, cx);
        assert_eq!(outputs[0]["data"]["text/plain"], json!(["chart 2"]));
        assert_eq!(outputs[1]["data"]["text/plain"], json!(["other"]));
    }

    #[gpui::test]
    fn test_outputs_from_a_file_are_saved_unchanged(cx: &mut TestAppContext) {
        let outputs = json!([
            stream("stderr", &["\r1/2", "\r2/2\n"]),
            stream("stderr", &["\x1b[31mred\x1b[0m\n"]),
        ]);
        let (cell, cx) = open(outputs.clone(), cx);
        let before = saved(&cell, cx);
        assert_eq!(before[0]["text"], json!(["\r1/2\r2/2\n"]));
        assert_eq!(before[1], outputs[1]);
    }

    struct TableHost(OutputView, Pixels);

    impl Render for TableHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w(self.1).children(self.0.render(0, window, cx))
        }
    }

    /// Draws a data frame as pandas sends it, in a window of this width, and returns the
    /// bounds of the output, of its table, and of the cells in the first row of data.
    fn draw_table(
        width: f32,
        header: &[&str],
        row: &[&str],
        cx: &mut VisualTestContext,
    ) -> (Bounds<Pixels>, Vec<Bounds<Pixels>>) {
        let cells = |tag: &str, texts: &[&str]| {
            texts
                .iter()
                .map(|text| format!("<{tag}>{text}</{tag}>"))
                .collect::<String>()
        };
        let html = format!(
            "<div><style scoped>.dataframe {{}}</style><table class=\"dataframe\"><thead><tr>{}</tr></thead><tbody><tr>{}</tr></tbody></table></div>",
            cells("th", header),
            cells("td", row),
        );
        let output = cx.update(|window, cx| {
            Output::new(
                &Media::new(vec![
                    MediaType::Html(html),
                    MediaType::Plain("plain".into()),
                ]),
                None,
                window,
                cx,
            )
        });
        let view = cx.new(|_| TableHost(OutputView::Rich(output), px(width)));
        let space = gpui::size(px(width), px(600.));
        cx.simulate_resize(space);
        // Once to parse the table, and once to draw it.
        for _ in 0..2 {
            cx.run_until_parked();
            let view = view.clone();
            cx.draw(gpui::Point::default(), space, move |_, _| div().child(view));
        }
        let table = cx.debug_bounds("markdown_table").unwrap();
        let cells = (0..row.len())
            .map(|column| {
                let selector = format!("markdown_table_cell_0_{column}");
                cx.debug_bounds(Box::leak(selector.into_boxed_str()))
                    .unwrap()
            })
            .collect();
        (table, cells)
    }

    #[gpui::test]
    fn suzuri_wide_tables_scroll_instead_of_breaking_words(cx: &mut TestAppContext) {
        let (_, cx) = open(json!([]), cx);
        let numbers = (0..40)
            .map(|column| (column * 1_000_003).to_string())
            .collect::<Vec<_>>();
        let numbers = numbers.iter().map(String::as_str).collect::<Vec<_>>();

        let (small, cells) = draw_table(800., &["", "a", "b"], &["0", "1", "2"], cx);
        let one_line = cells[0].size.height;
        assert!(
            small.size.width < px(400.),
            "a small table is not stretched"
        );

        let (wide, cells) = draw_table(800., &numbers, &numbers, cx);
        assert_eq!(cells[39].size.height, one_line, "numbers are not broken");
        assert!(wide.size.width > px(800.));
        assert!(cells[39].right() <= wide.right());

        // Sentences still wrap to fit, but not inside a word.
        let sentence = "several words that wrap ".repeat(10);
        let (prose, cells) = draw_table(800., &["", "a", "b"], &["1000003", &sentence, "x"], cx);
        assert!(prose.size.width <= px(800.));
        assert!(cells[1].size.height > one_line);
    }

    #[gpui::test]
    fn test_wide_table_stays_within_its_cell(cx: &mut TestAppContext) {
        let row = "<td>1000003</td>".repeat(40);
        let html = format!("<table><tr>{row}</tr><tr>{row}</tr></table>");
        let (cell, cx) = open(
            json!([{"output_type": "display_data", "metadata": {}, "data": {"text/html": html}}]),
            cx,
        );
        let space = gpui::size(px(800.), px(600.));
        cx.simulate_resize(space);
        for _ in 0..2 {
            cx.run_until_parked();
            let cell = cell.clone();
            cx.draw(gpui::Point::default(), space, move |_, _| {
                div().w(px(800.)).child(cell)
            });
        }
        let table = cx.debug_bounds("markdown_table").unwrap();
        let visible = cx.debug_bounds("wide_table").unwrap();
        assert!(table.size.width > px(2000.));
        // The cell has 45px of padding and border on the right.
        assert!(visible.right() <= px(755.), "{visible:?}");
    }
}
