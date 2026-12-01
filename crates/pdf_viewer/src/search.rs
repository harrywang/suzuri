use std::ops::Range;
use std::sync::Arc;

use gpui::{AnyElement, App, AppContext as _, Context, Task, Window, point, px};
use project::search::SearchQuery;
use settings::SeedQuerySetting;
use theme::ActiveTheme as _;
use workspace::searchable::{Direction, SearchEvent, SearchOptions, SearchToken, SearchableItem};

use super::pdf_renderer::PageText;
use super::{PAGE_CANVAS_MARGIN_PX, PdfViewer};

/// One match of a find query: the glyphs it covers on a page, end exclusive.
/// Matches never cross a page, since each page's text is searched on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdfSearchMatch {
    page: usize,
    glyphs: Range<usize>,
}

impl PdfSearchMatch {
    #[cfg(test)]
    pub(crate) fn location(&self) -> (usize, Range<usize>) {
        (self.page, self.glyphs.clone())
    }
}

fn find_in_pages(query: &SearchQuery, pages: &[(usize, Arc<PageText>)]) -> Vec<PdfSearchMatch> {
    let mut matches = Vec::new();
    for (page, text) in pages {
        for byte_range in query.search_str(&text.text) {
            let Some(glyphs) = text.glyphs_for(byte_range) else {
                continue;
            };
            let search_match = PdfSearchMatch {
                page: *page,
                glyphs,
            };
            // A ligature is one glyph, so "f" and "i" in "fi" both land on it.
            if matches.last() != Some(&search_match) {
                matches.push(search_match);
            }
        }
    }
    matches
}

impl PdfViewer {
    /// Where a match starts, as a page and PDF points below its top edge,
    /// comparable with `reading_position`.
    fn search_match_position(&self, search_match: &PdfSearchMatch) -> Option<(usize, f32)> {
        let glyph = self
            .text_layouts
            .get(&search_match.page)?
            .glyphs
            .get(search_match.glyphs.start)?;
        Some((search_match.page, glyph.y - glyph.font_size))
    }

    /// Scrolls a match into view, panning to it when zoomed in. A match
    /// already on screen stays where it is, so stepping between matches on
    /// one screen does not move the page under the reader.
    fn reveal_search_match(&mut self, search_match: &PdfSearchMatch, cx: &mut Context<Self>) {
        let Some(layout) = self.text_layouts.get(&search_match.page) else {
            return;
        };
        let (Some(first), Some(last)) = (
            layout.glyphs.get(search_match.glyphs.start),
            layout.glyphs.get(search_match.glyphs.end.saturating_sub(1)),
        ) else {
            return;
        };
        let Some(page_width) = self
            .page_dimensions()
            .get(search_match.page)
            .map(|dimensions| dimensions.width)
            .filter(|width| *width > 0.0)
        else {
            return;
        };
        let top_points = first.y - first.font_size;
        let bottom_points = last.y + last.font_size * 0.3;
        let left_points = first.x;
        let right_points = last.x + last.width;

        let bounds = self.scroll_handle.bounds();
        let viewport_width: f32 = bounds.size.width.into();
        let viewport_height: f32 = bounds.size.height.into();
        if viewport_width <= 0.0 || viewport_height <= 0.0 {
            self.scroll_to_page_point(search_match.page, top_points.max(0.0), cx);
            return;
        }
        let fit_width = Self::page_fit_width(viewport_width);

        // `set_scroll_to_page_point` lines a column position up with the
        // canvas gutter, so that is where column positions sit relative to the
        // scroll position.
        let scroll_top = self.scroll_top();
        let match_top = self.column_y_of(search_match.page, top_points, fit_width)
            + PAGE_CANVAS_MARGIN_PX
            - scroll_top;
        let match_bottom = self.column_y_of(search_match.page, bottom_points, fit_width)
            + PAGE_CANVAS_MARGIN_PX
            - scroll_top;
        if match_top < 0.0 || match_bottom > viewport_height {
            // A third of the way down, so the lines above give it context.
            let max_top = f32::from(self.scroll_handle.max_offset().y).max(0.0);
            let top = (scroll_top + match_top - viewport_height / 3.0).clamp(0.0, max_top);
            let offset = self.scroll_handle.offset();
            self.scroll_handle.set_offset(point(offset.x, px(-top)));
        }

        // Pages are centred, then shifted by `pan_x`; see `clamp_pan`.
        let scale = fit_width / page_width * self.zoom_level;
        let page_left =
            (viewport_width - fit_width * self.zoom_level) / 2.0 + f32::from(self.pan_x);
        let match_left = page_left + left_points * scale;
        let match_right = page_left + right_points * scale;
        if match_left < 0.0 || match_right > viewport_width {
            self.pan_x += px(viewport_width / 2.0 - (match_left + match_right) / 2.0);
            self.clamp_pan();
        }

        self.request_visible_pages(cx);
        cx.notify();
    }

    pub(crate) fn search_highlights_for_page(
        &self,
        page_index: usize,
        scale: f32,
        cx: &App,
    ) -> Vec<AnyElement> {
        let Some(layout) = self.text_layouts.get(&page_index) else {
            return Vec::new();
        };
        let first = self
            .search_matches
            .partition_point(|search_match| search_match.page < page_index);
        let end = self
            .search_matches
            .partition_point(|search_match| search_match.page <= page_index);
        let colors = cx.theme().colors();
        let mut highlights = Vec::new();
        for (match_index, search_match) in
            self.search_matches.iter().enumerate().take(end).skip(first)
        {
            let color = if self.active_search_match == Some(match_index) {
                colors.search_active_match_background
            } else {
                colors.search_match_background
            };
            for glyph in layout
                .glyphs
                .get(search_match.glyphs.clone())
                .into_iter()
                .flatten()
            {
                highlights.push(Self::glyph_highlight(glyph, scale, color));
            }
        }
        highlights
    }

    /// Clears matches the bar still holds when the text they point into is
    /// replaced, and asks it to search again.
    pub(crate) fn invalidate_search_matches(&mut self, cx: &mut Context<Self>) {
        self.search_matches.clear();
        self.active_search_match = None;
        cx.emit(SearchEvent::MatchesInvalidated);
    }
}

impl SearchableItem for PdfViewer {
    type Match = PdfSearchMatch;

    fn supported_options(&self) -> SearchOptions {
        SearchOptions {
            case: true,
            word: true,
            regex: true,
            replacement: false,
            selection: false,
            select_all: false,
            find_in_results: false,
        }
    }

    fn get_matches(&self, _window: &mut Window, _cx: &mut App) -> (Vec<Self::Match>, SearchToken) {
        (self.search_matches.clone(), SearchToken::default())
    }

    fn clear_matches(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_matches.is_empty() {
            self.search_matches.clear();
            self.active_search_match = None;
            cx.notify();
        }
    }

    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_matches = matches.to_vec();
        self.active_search_match = active_match_index;
        cx.notify();
    }

    fn query_suggestion(
        &mut self,
        _seed_query_override: Option<SeedQuerySetting>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> String {
        self.selected_text().unwrap_or_default()
    }

    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(search_match) = matches.get(index) {
            self.active_search_match = Some(index);
            self.reveal_search_match(search_match, cx);
        }
    }

    fn select_matches(
        &mut self,
        _matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn replace(
        &mut self,
        _: &Self::Match,
        _: &SearchQuery,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn find_matches(
        &mut self,
        query: Arc<SearchQuery>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Self::Match>> {
        // Pages still being extracted are not searched yet; the extractor
        // asks the bar to search again once every page is in.
        let pages: Vec<(usize, Arc<PageText>)> = (0..self.page_count())
            .filter_map(|page| {
                let layout = self.text_layouts.get(&page)?;
                Some((page, layout.text.clone()))
            })
            .collect();
        cx.background_spawn(async move { find_in_pages(&query, &pages) })
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if matches.is_empty() {
            return None;
        }
        // Like the editor searching from its cursor: from the active match,
        // compared by glyph so matches sharing a line stay apart, or else
        // from the top of the view.
        if let Some(active) = self
            .active_search_match
            .and_then(|index| self.search_matches.get(index))
        {
            let current = (active.page, active.glyphs.start);
            let start =
                |search_match: &PdfSearchMatch| (search_match.page, search_match.glyphs.start);
            return match direction {
                Direction::Next => matches
                    .iter()
                    .position(|search_match| start(search_match) >= current)
                    .or(Some(0)),
                Direction::Prev => matches
                    .iter()
                    .rposition(|search_match| start(search_match) <= current)
                    .or(Some(matches.len() - 1)),
            };
        }

        let viewport_width: f32 = self.scroll_handle.bounds().size.width.into();
        let current = self
            .reading_position(Self::page_fit_width(viewport_width))
            .unwrap_or((0, 0.0));
        let position = |search_match: &PdfSearchMatch| {
            self.search_match_position(search_match)
                .unwrap_or((search_match.page, 0.0))
        };
        match direction {
            Direction::Next => matches
                .iter()
                .position(|search_match| position(search_match) >= current)
                .or(Some(0)),
            Direction::Prev => matches
                .iter()
                .rposition(|search_match| position(search_match) <= current)
                .or(Some(matches.len() - 1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_renderer::{PageTextLayout, TextGlyph};
    use util::paths::PathMatcher;

    /// A page of `lines`, one glyph per character, 10 points apart on a line
    /// and 20 between lines, so lines are joined by a synthetic space.
    fn page(lines: &[&str]) -> Arc<PageText> {
        let glyphs: Vec<TextGlyph> = lines
            .iter()
            .enumerate()
            .flat_map(|(line, text)| {
                text.chars()
                    .enumerate()
                    .map(move |(column, character)| TextGlyph {
                        character: character.to_string(),
                        x: column as f32 * 10.0,
                        y: 100.0 + line as f32 * 20.0,
                        width: 10.0,
                        font_size: 10.0,
                        is_block_start: false,
                    })
            })
            .collect();
        PageTextLayout::new(glyphs, Vec::new()).text
    }

    fn text_query(text: &str, whole_word: bool, case_sensitive: bool) -> SearchQuery {
        SearchQuery::text(
            text,
            whole_word,
            case_sensitive,
            false,
            PathMatcher::default(),
            PathMatcher::default(),
            false,
            None,
        )
        .expect("a valid query")
    }

    fn found(query: &SearchQuery, pages: &[(usize, Arc<PageText>)]) -> Vec<(usize, Range<usize>)> {
        find_in_pages(query, pages)
            .into_iter()
            .map(|search_match| (search_match.page, search_match.glyphs))
            .collect()
    }

    #[test]
    fn matches_map_to_the_glyphs_they_cover() {
        let pages = [(0, page(&["Hello World"]))];
        assert_eq!(
            found(&text_query("World", false, false), &pages),
            [(0, 6..11)]
        );
        assert_eq!(
            found(&text_query("o", false, false), &pages),
            [(0, 4..5), (0, 7..8)]
        );
    }

    #[test]
    fn a_match_can_span_a_line_wrap() {
        // "first" is glyphs 0..5 and "line" starts the second line at glyph 5,
        // joined in the text by a space that belongs to no glyph.
        let pages = [(0, page(&["first", "line"]))];
        assert_eq!(found(&text_query("t l", false, false), &pages), [(0, 4..6)]);
    }

    #[test]
    fn a_match_of_only_synthetic_spaces_is_dropped() {
        let pages = [(0, page(&["first", "line"]))];
        assert_eq!(found(&text_query(" ", false, false), &pages), []);
    }

    #[test]
    fn case_and_whole_word_options_apply() {
        let pages = [(0, page(&["Word words word"]))];
        assert_eq!(
            found(&text_query("word", false, true), &pages),
            [(0, 5..9), (0, 11..15)]
        );
        assert_eq!(
            found(&text_query("word", true, false), &pages),
            [(0, 0..4), (0, 11..15)]
        );
    }

    #[test]
    fn matches_come_back_in_page_order() {
        let pages = [
            (0, page(&["needle"])),
            (1, page(&["hay"])),
            (2, page(&["needle needle"])),
        ];
        assert_eq!(
            found(&text_query("needle", false, false), &pages),
            [(0, 0..6), (2, 0..6), (2, 7..13)]
        );
    }
}
