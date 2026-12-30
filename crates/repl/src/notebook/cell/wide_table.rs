//! Lets a table that is too wide for its cell scroll sideways. The Markdown renderer
//! shrinks a table until it fits, down to one character per line.

use gpui::{AnyElement, App, Font, FontWeight, Pixels, SharedString, TextRun, Window, px};
use markdown::{MarkdownFont, MarkdownStyle};
use ui::{ScrollAxes, Scrollbars, WithScrollbar as _, prelude::*};

/// Longer words, such as URLs, may be broken. In multiples of the font size.
const MAX_WORD_WIDTH: f32 = 30.;
const TABLE_BORDERS: Pixels = px(3.);
const CELL_BORDER: Pixels = px(1.);

struct Measured {
    font: Font,
    font_size: Pixels,
    width: Option<Pixels>,
}

/// Draws `content`, which shows `source`, so that its tables get the width they need.
pub(super) fn scroll_wide_tables(
    id: impl Into<ElementId>,
    source: SharedString,
    content: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    let style = MarkdownStyle::themed(MarkdownFont::Editor, window, cx);
    let font = style.base_text_style.font();
    // The renderer takes the size from the elements around it, not from its style. It is
    // set below too, because the text has to be drawn at the size it was measured at.
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());

    // The output never changes, so it is measured again only for another font.
    let measured = window.use_keyed_state((id.clone(), "table-width"), cx, |_, _| None::<Measured>);
    let width = match measured.read(cx) {
        Some(measured) if measured.font == font && measured.font_size == font_size => {
            measured.width
        }
        _ => {
            let width = narrowest_width(&source, &style, font_size, window);
            measured.update(cx, |measured, _| {
                *measured = Some(Measured {
                    font,
                    font_size,
                    width,
                })
            });
            width
        }
    };
    let Some(width) = width else {
        return content;
    };
    div()
        .id((id.clone(), "wide-table"))
        .debug_selector(|| "wide_table".into())
        .w_full()
        .restrict_scroll_to_axis()
        .custom_scrollbars(
            Scrollbars::new(ScrollAxes::Horizontal)
                .id((id, "wide-table-scrollbar"))
                .notify_content(),
            window,
            cx,
        )
        .child(div().min_w(width).text_size(font_size).child(content))
        .into_any_element()
}

/// The least width at which the renderer breaks no word in any of the tables.
///
/// It gives the columns equal shares of the width, except that a column takes no more
/// than its text needs on one line. So every share has to fit the longest word.
fn narrowest_width(
    source: &str,
    style: &MarkdownStyle,
    font_size: Pixels,
    window: &Window,
) -> Option<Pixels> {
    let padding = style.table_cell_padding.x * 2. + CELL_BORDER;
    let measure = |text: &str, is_header: bool| {
        let mut font = style.base_text_style.font();
        if is_header {
            font.weight = FontWeight::SEMIBOLD;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: style.base_text_style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .layout_line(text, font_size, &[run], None);
        line.width.ceil()
    };

    tables(source)
        .into_iter()
        .map(|rows| {
            let mut columns: Vec<Pixels> = Vec::new();
            let mut longest_word = Pixels::ZERO;
            for (index, row) in rows.into_iter().enumerate() {
                for (column, text) in row.into_iter().enumerate() {
                    let width = measure(text, index == 0);
                    if column == columns.len() {
                        columns.push(width);
                    } else {
                        columns[column] = columns[column].max(width);
                    }
                    if width > longest_word {
                        for word in text.split_whitespace() {
                            longest_word = longest_word.max(measure(word, index == 0));
                        }
                    }
                }
            }
            let share = longest_word.min(font_size * MAX_WORD_WIDTH);
            columns
                .into_iter()
                .map(|column| column.min(share) + padding)
                .fold(TABLE_BORDERS, |sum, column| sum + column)
        })
        .reduce(Pixels::max)
}

/// The cells of each table in the Markdown that an HTML output is converted to.
fn tables(source: &str) -> Vec<Vec<Vec<&str>>> {
    let mut tables = Vec::new();
    let mut table = Vec::new();
    for line in source.lines().chain([""]) {
        let line = line.trim();
        if let Some(row) = line.strip_prefix('|') {
            let row = row.strip_suffix('|').unwrap_or(row);
            let cells = row.split('|').map(str::trim).collect::<Vec<_>>();
            let is_separator = cells.iter().all(|cell| {
                cell.contains('-') && cell.chars().all(|character| "-:".contains(character))
            });
            // Only the second row can be one. A later row of dashes is data.
            if !(is_separator && table.len() == 1) {
                table.push(cells);
            }
        } else if !table.is_empty() {
            tables.push(std::mem::take(&mut table));
        }
    }
    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_finding_tables() {
        assert_eq!(
            tables("text\n|  | a |\n| --- | :-: |\n| 0 | x y |\n| - | - |\nmore\n| b |"),
            [
                vec![vec!["", "a"], vec!["0", "x y"], vec!["-", "-"]],
                vec![vec!["b"]],
            ]
        );
        assert!(tables("no table").is_empty());
    }
}
