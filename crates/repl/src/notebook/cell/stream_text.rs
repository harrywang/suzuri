//! The text a cell has printed, after its carriage returns, backspaces and cursor
//! movements have been carried out.
//!
//! A progress bar redraws itself by printing over the line it is on. Kept as printed, a
//! long run leaves thousands of copies of the bar on screen and in the file, so the text
//! is stored the way a terminal would leave it. Colors stay in it as escape sequences,
//! which is how Jupyter stores them.

use std::ops::Range;

/// An escape sequence still incomplete after this many bytes is treated as text.
const MAX_ESCAPE_LEN: usize = 4096;

#[derive(Default)]
pub(super) struct StreamText {
    text: String,
    /// How many lines above the last one the cursor is.
    rows_up: usize,
    /// The cursor's column, or `None` at the end of the last line, where printing appends.
    column: Option<usize>,
    style: Style,
    /// The style that the escape sequences in `text` leave in effect at its end.
    written_style: Style,
    /// The start of an escape sequence that the next chunk should complete.
    incomplete: String,
    /// Where `text` first changed since `take_changed_from`, other than by growing.
    changed_from: Option<usize>,
}

impl StreamText {
    pub(super) fn as_str(&self) -> &str {
        &self.text
    }

    pub(super) fn take_changed_from(&mut self) -> Option<usize> {
        self.changed_from.take()
    }

    pub(super) fn push(&mut self, chunk: &str) {
        let mut input = std::mem::take(&mut self.incomplete);
        input.push_str(chunk);
        let mut rest = input.as_str();
        while let Some(index) = rest.find(['\r', '\n', '\x08', '\x1b']) {
            let (before, control) = rest.split_at(index);
            self.write(before);
            if !control.starts_with('\x1b') {
                match control.as_bytes().first() {
                    Some(b'\n') => self.line_feed(),
                    Some(b'\r') => self.move_to_column(0),
                    _ => self.move_to_column(self.current_column().saturating_sub(1)),
                }
                rest = control.get(1..).unwrap_or_default();
                continue;
            }
            match escape_len(control) {
                Some(len) => {
                    let (sequence, after) = control.split_at(len);
                    self.escape(sequence);
                    rest = after;
                }
                None if control.len() < MAX_ESCAPE_LEN => {
                    self.incomplete = control.to_string();
                    return;
                }
                None => {
                    rest = control.get(1..).unwrap_or_default();
                }
            }
        }
        self.write(rest);
    }

    fn write(&mut self, run: &str) {
        if run.is_empty() {
            return;
        }
        let Some(column) = self.column else {
            self.sync_style();
            self.text.push_str(run);
            return;
        };
        let style = self.style.clone();
        let written = run.chars().count();
        self.edit_line(|cells| {
            while cells.len() < column {
                cells.push(StyledChar::default());
            }
            let end = (column + written).min(cells.len());
            cells.splice(
                column..end,
                run.chars().map(|character| StyledChar {
                    character,
                    style: style.clone(),
                }),
            );
        });
        self.move_to_column(column + written);
    }

    fn line_feed(&mut self) {
        if self.rows_up > 0 {
            self.rows_up -= 1;
            self.move_to_column(0);
        } else {
            self.text.push('\n');
            self.column = None;
        }
    }

    fn escape(&mut self, sequence: &str) {
        let Some((parameters, command)) = sequence.strip_prefix("\x1b[").and_then(|body| {
            Some((
                body.get(..body.len().checked_sub(1)?)?,
                body.chars().last()?,
            ))
        }) else {
            // Links and other sequences without an effect on the layout.
            if self.column.is_none() {
                self.text.push_str(sequence);
            }
            return;
        };
        let count = parameters.parse::<usize>().unwrap_or(1).max(1);
        match command {
            'm' => {
                let is_in_text = self.column.is_none() && self.style == self.written_style;
                self.style.apply(parameters);
                if is_in_text {
                    self.text.push_str(sequence);
                    self.written_style = self.style.clone();
                }
            }
            'A' => {
                let column = self.current_column();
                let above = self.text.bytes().rev().filter(|byte| *byte == b'\n');
                self.rows_up = above.take(self.rows_up.saturating_add(count)).count();
                self.move_to_column(column);
            }
            'B' => {
                let column = self.current_column();
                self.rows_up = self.rows_up.saturating_sub(count);
                self.move_to_column(column);
            }
            'C' => self.move_to_column(self.current_column().saturating_add(count).min(1024)),
            'D' => self.move_to_column(self.current_column().saturating_sub(count)),
            'G' => self.move_to_column((count - 1).min(1024)),
            'K' => {
                let column = self.current_column();
                match parameters {
                    "" | "0" => {
                        if self.column.is_some() {
                            self.edit_line(|cells| cells.truncate(column));
                        }
                    }
                    "1" => self.edit_line(|cells| {
                        for cell in cells.iter_mut().take(column + 1) {
                            *cell = StyledChar::default();
                        }
                    }),
                    _ => self.edit_line(|cells| cells.clear()),
                }
                self.move_to_column(column);
            }
            _ => {}
        }
    }

    fn move_to_column(&mut self, column: usize) {
        if self.rows_up == 0 && column == visible_len(&self.text[self.line()]) {
            self.column = None;
        } else {
            self.column = Some(column);
        }
    }

    /// Printing over a line leaves the style in effect out of `text`, so it has to be put
    /// there before more is appended.
    fn sync_style(&mut self) {
        if self.style != self.written_style {
            self.style.write_after(&self.written_style, &mut self.text);
            self.written_style = self.style.clone();
        }
    }

    fn current_column(&self) -> usize {
        self.column
            .unwrap_or_else(|| visible_len(&self.text[self.line()]))
    }

    /// The range of the line that the cursor is on, without its line break.
    fn line(&self) -> Range<usize> {
        let mut end = self.text.len();
        for _ in 0..self.rows_up {
            end = self.text[..end].rfind('\n').unwrap_or(0);
        }
        let start = self.text[..end].rfind('\n').map_or(0, |index| index + 1);
        start..end
    }

    fn edit_line(&mut self, edit: impl FnOnce(&mut Vec<StyledChar>)) {
        let range = self.line();
        let mut cells = parse_line(&self.text[range.clone()]);
        edit(&mut cells);

        let mut line = String::with_capacity(range.len());
        let mut style = Style::default();
        for cell in cells {
            if cell.style != style {
                cell.style.write_after(&style, &mut line);
                style = cell.style;
            }
            line.push(cell.character);
        }
        Style::default().write_after(&style, &mut line);

        if self.rows_up == 0 {
            self.written_style = Style::default();
        }
        self.changed_from = Some(
            self.changed_from
                .map_or(range.start, |from| from.min(range.start)),
        );
        self.text.replace_range(range, &line);
    }
}

#[derive(Clone)]
struct StyledChar {
    character: char,
    style: Style,
}

impl Default for StyledChar {
    fn default() -> Self {
        Self {
            character: ' ',
            style: Style::default(),
        }
    }
}

fn parse_line(line: &str) -> Vec<StyledChar> {
    let mut cells = Vec::with_capacity(line.len());
    let mut style = Style::default();
    for_each_run(line, |run, is_escape| {
        if is_escape {
            style.apply_sequence(run);
        } else {
            cells.extend(run.chars().map(|character| StyledChar {
                character,
                style: style.clone(),
            }));
        }
    });
    cells
}

fn visible_len(line: &str) -> usize {
    let mut len = 0;
    for_each_run(line, |run, is_escape| {
        if !is_escape {
            len += run.chars().count();
        }
    });
    len
}

fn for_each_run(text: &str, mut visit: impl FnMut(&str, bool)) {
    let mut rest = text;
    while let Some(index) = rest.find('\x1b') {
        let (before, escape) = rest.split_at(index);
        visit(before, false);
        let (sequence, after) = escape.split_at(escape_len(escape).unwrap_or(1));
        visit(sequence, true);
        rest = after;
    }
    visit(rest, false);
}

/// The length of the escape sequence that `text` starts with, if all of it is there.
fn escape_len(text: &str) -> Option<usize> {
    let mut characters = text.char_indices().skip(1);
    match characters.next()?.1 {
        '[' => characters
            .find(|(_, character)| matches!(character, '\x40'..='\x7e'))
            .map(|(index, _)| index + 1),
        ']' => {
            let bell = text.find('\x07').map(|index| index + 1);
            let terminator = text.find("\x1b\\").map(|index| index + 2);
            match (bell, terminator) {
                (Some(bell), Some(terminator)) => Some(bell.min(terminator)),
                (bell, terminator) => bell.or(terminator),
            }
        }
        character => Some(1 + character.len_utf8()),
    }
}

/// The colors and attributes that escape sequences have put in effect.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(super) struct Style {
    foreground: Option<String>,
    background: Option<String>,
    attributes: Vec<u8>,
}

impl Style {
    /// Applies every style sequence in `text`.
    pub(super) fn advance(&mut self, text: &str) {
        for_each_run(text, |run, is_escape| {
            if is_escape {
                self.apply_sequence(run);
            }
        });
    }

    pub(super) fn sequence(&self) -> String {
        let mut sequence = String::new();
        self.write_after(&Style::default(), &mut sequence);
        sequence
    }

    fn apply_sequence(&mut self, sequence: &str) {
        if let Some(parameters) = sequence
            .strip_prefix("\x1b[")
            .and_then(|body| body.strip_suffix('m'))
        {
            self.apply(parameters);
        }
    }

    fn apply(&mut self, parameters: &str) {
        let mut parameters = parameters.split([';', ':']);
        while let Some(parameter) = parameters.next() {
            let code = parameter.parse::<u8>().unwrap_or(0);
            match code {
                0 => *self = Self::default(),
                38 | 48 => {
                    let mode = parameters.next().unwrap_or_default();
                    let len = if mode == "2" { 3 } else { 1 };
                    let mut color = format!("{code};{mode}");
                    for component in parameters.by_ref().take(len) {
                        color.push(';');
                        color.push_str(component);
                    }
                    if code == 38 {
                        self.foreground = Some(color);
                    } else {
                        self.background = Some(color);
                    }
                }
                30..=37 | 90..=97 => self.foreground = Some(code.to_string()),
                40..=47 | 100..=107 => self.background = Some(code.to_string()),
                39 => self.foreground = None,
                49 => self.background = None,
                1..=9 if !self.attributes.contains(&code) => self.attributes.push(code),
                22 => self
                    .attributes
                    .retain(|attribute| !matches!(attribute, 1 | 2)),
                23..=29 => self.attributes.retain(|attribute| *attribute != code - 20),
                _ => {}
            }
        }
    }

    fn write_after(&self, previous: &Style, output: &mut String) {
        if self == previous {
            return;
        }
        if *previous != Style::default() {
            output.push_str("\x1b[0m");
        }
        let codes = self
            .attributes
            .iter()
            .map(|attribute| attribute.to_string())
            .chain(self.foreground.clone())
            .chain(self.background.clone())
            .collect::<Vec<_>>();
        if !codes.is_empty() {
            output.push_str("\x1b[");
            output.push_str(&codes.join(";"));
            output.push('m');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints the chunks, and checks that the result does not depend on how the text
    /// was divided into them.
    fn print(chunks: &[&str]) -> String {
        let mut whole = StreamText::default();
        for chunk in chunks {
            whole.push(chunk);
        }
        let mut by_character = StreamText::default();
        for character in chunks.concat().chars() {
            by_character.push(character.encode_utf8(&mut [0; 4]));
        }
        assert_eq!(whole.text, by_character.text);
        whole.text
    }

    #[test]
    fn test_ordinary_text_is_kept_as_printed() {
        for text in [
            "one\ntwo\n\nthree",
            "\x1b[31mred\x1b[0m plain \x1b[1;32mbold\x1b[0m\n",
            "\x1b[31mred across\nlines\x1b[0m\n",
            "中文 and é\n\ttab  \n",
        ] {
            assert_eq!(print(&[text]), text);
        }
        assert_eq!(print(&["one\r\ntwo\r\n"]), "one\ntwo\n");
    }

    #[test]
    fn test_a_carriage_return_prints_over_the_line() {
        assert_eq!(
            print(&["start\n", "\r1/20", "\r2/20", "\r20/20\n", "done"]),
            "start\n20/20\ndone"
        );
        assert_eq!(print(&["longer", "\rab"]), "abnger");
        assert_eq!(print(&["中文字\r英"]), "英文字");
        assert_eq!(print(&["gone\r    \r"]), "    ");
        assert_eq!(print(&["gone\x1b[2K\rnew"]), "new");
        assert_eq!(print(&["longer\rab\x1b[K"]), "ab");
        assert_eq!(print(&["abc\x08\x08X"]), "aXc");
    }

    #[test]
    fn test_nested_progress_bars_move_between_lines() {
        // What tqdm prints for a bar inside a bar.
        assert_eq!(
            print(&[
                "\router 0/2",
                "\n",
                "\rinner 0/9",
                "\x1b[A",
                "\n",
                "\rinner 9/9",
                "\x1b[A",
                "\router 1/2",
                "\n",
                "\rinner 3/9",
                "\x1b[A",
                "\router 2/2",
                "\n",
                "\n",
                "end",
            ]),
            "outer 2/2\ninner 3/9\nend"
        );
    }

    #[test]
    fn test_colors_survive_printing_over_a_line() {
        assert_eq!(
            print(&["\r\x1b[32m1/2\x1b[0m", "\r\x1b[32m2/2\x1b[0m\n"]),
            "\x1b[32m2/2\x1b[0m\n"
        );
        assert_eq!(
            print(&["\x1b[31mabc\x1b[0m\r\x1b[38;5;200mX"]),
            "\x1b[38;5;200mX\x1b[0m\x1b[31mbc\x1b[0m"
        );
        assert_eq!(
            print(&["ab\r\x1b[32mcd", "ef\x1b[0m"]),
            "\x1b[32mcd\x1b[0m\x1b[32mef\x1b[0m"
        );
    }

    #[test]
    fn test_changes_are_reported_from_the_first_line_printed_over() {
        let mut stream = StreamText::default();
        stream.push("one\ntwo\n");
        assert_eq!(stream.take_changed_from(), None);
        stream.push("three\rT");
        assert_eq!(stream.take_changed_from(), Some(8));
        stream.push("\x1b[2A\rO");
        assert_eq!(stream.take_changed_from(), Some(0));
        assert_eq!(stream.as_str(), "One\ntwo\nThree");
    }
}
