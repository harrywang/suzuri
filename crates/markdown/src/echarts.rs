//! ECharts fenced blocks: detection, caching, and painting.
//!
//! Mirrors `mermaid.rs`: extraction runs with the parser, rendering runs in the
//! background, and the preview paints a cached raster. The SVG itself comes
//! from `echan-suzuri`, which is GPUI-free.

use async_lock::{Semaphore, SemaphoreGuard};
use collections::HashMap;
use echan_suzuri::{
    Appearance, BlockSpec, Diagnostic, OperationControl, Severity, SourceLimits, render_block,
};
use gpui::{
    AnyElement, App, AppContext, Context, ElementId, HighlightStyle, ImageSource, IntoElement,
    RenderImage, SMOOTH_SVG_SCALE_FACTOR, SharedString, Stateful, StyledText, Task, TextStyle,
    Window, img, px,
};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use theme::ActiveTheme;
use ui::prelude::*;

use crate::parser::{CodeBlockKind, MarkdownEvent, MarkdownTag};

use super::{Markdown, MarkdownStyle, ParsedMarkdown};

#[derive(Clone, Debug)]
pub(crate) struct ParsedEchartsChart {
    pub(crate) content_range: Range<usize>,
    pub(crate) contents: ParsedEchartsChartContents,
    /// Set when the block cannot render (unreadable or unparsable source).
    pub(crate) error: Option<SharedString>,
    /// Text shown when `error` is set: the block itself, not its body.
    pub(crate) display_source: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ParsedEchartsChartContents {
    pub(crate) json: SharedString,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Cache identity: the option document, its canvas, and the preview appearance.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct EchartsCacheKey {
    contents: ParsedEchartsChartContents,
    dark: bool,
}

impl EchartsCacheKey {
    pub(crate) fn new(contents: ParsedEchartsChartContents, dark: bool) -> Self {
        Self { contents, dark }
    }

    pub(crate) fn contents(&self) -> &ParsedEchartsChartContents {
        &self.contents
    }

    pub(crate) fn dark(&self) -> bool {
        self.dark
    }
}

/// Charts rasterizing at once. A document may carry dozens of blocks; starting
/// them all together saturates a small machine and stalls the preview.
const MAX_CONCURRENT_RENDERS: usize = 2;

/// Raster policy shared by every chart in a document when the document is
/// rendered as separate [`Markdown`] entities, as the live preview does (one
/// entity per block). Without it each entity would admit its own
/// [`MAX_CONCURRENT_RENDERS`] rasters and measure its scale as if it held the
/// whole document's charts: a document whose blocks scroll into view together
/// could start a dozen rasters at once, at the single-chart 2x scale.
///
/// The live preview owns one budget per editor, updates the total canvas area
/// as it decorates blocks, and hands the same instance to every block.
pub struct EchartsRasterBudget {
    /// Sum of the CSS area of every chart in the document, as `f64` bits.
    total_css_pixels: AtomicU64,
    permits: Semaphore,
}

impl EchartsRasterBudget {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            total_css_pixels: AtomicU64::new(0),
            permits: Semaphore::new(MAX_CONCURRENT_RENDERS),
        })
    }

    /// Sets the document's total chart area in CSS pixels. The scale is derived
    /// from it on the next raster; charts already rendering keep their scale.
    pub fn set_total_css_pixels(&self, pixels: f64) {
        self.total_css_pixels
            .store(pixels.max(0.0).to_bits(), Ordering::Relaxed);
    }

    fn total_css_pixels(&self) -> f64 {
        f64::from_bits(self.total_css_pixels.load(Ordering::Relaxed))
    }

    fn scale(&self) -> f32 {
        document_raster_scale(self.total_css_pixels())
    }

    /// Waits for a raster slot. Fair: waiters hold their place, so a chart that
    /// reaches the viewport does not starve behind a long queue.
    async fn acquire(&self) -> SemaphoreGuard<'_> {
        self.permits.acquire().await
    }
}

#[derive(Default, Clone)]
pub(crate) struct EchartsState {
    cache: HashMap<EchartsCacheKey, Arc<CachedEchartsChart>>,
    pending: VecDeque<EchartsCacheKey>,
    /// Renders occupying a concurrency slot. Keyed rather than counted so a
    /// cancelled chart returns its slot even if its task never finishes.
    active: HashSet<EchartsCacheKey>,
    /// Raster scale shared by the document's charts, set by [`Self::update`].
    document_scale: f32,
    /// Shared concurrency and scale policy. Present when the document's blocks
    /// are separate entities, as in the live preview.
    budget: Option<Arc<EchartsRasterBudget>>,
}

impl EchartsState {
    pub(crate) fn clear(&mut self, cx: &mut App) {
        self.cancel_all();
        self.pending.clear();
        self.active.clear();
        for cached in self.cache.values() {
            if let Some(Ok(image)) = cached.render_image.get() {
                cx.drop_image(image.clone(), None);
            }
        }
        self.cache.clear();
    }

    pub(crate) fn update(
        &mut self,
        parsed: &ParsedMarkdown,
        dark: bool,
        cx: &mut Context<Markdown>,
    ) {
        let mut new_order = Vec::new();
        for chart in parsed.echarts_charts.values() {
            if chart.error.is_some() {
                continue;
            }
            new_order.push(EchartsCacheKey::new(chart.contents.clone(), dark));
        }
        let css_pixels: f64 = new_order
            .iter()
            .map(|key| f64::from(key.contents().width) * f64::from(key.contents().height))
            .sum();
        self.document_scale = match &self.budget {
            Some(budget) => budget.scale(),
            None => document_raster_scale(css_pixels),
        };

        for key in &new_order {
            if !self.cache.contains_key(key) {
                self.cache
                    .insert(key.clone(), Arc::new(CachedEchartsChart::new()));
                self.pending.push_back(key.clone());
            }
        }

        let new_order_set: HashSet<_> = new_order.iter().cloned().collect();
        self.cache.retain(|key, cached| {
            let keep = new_order_set.contains(key);
            if !keep {
                cached.control.cancel();
                if let Some(Ok(image)) = cached.render_image.get() {
                    cx.drop_image(image.clone(), None);
                }
            }
            keep
        });
        self.retain_present();
    }

    /// Starts queued rasters within the per-entity concurrency bound. The shared
    /// [`EchartsRasterBudget`], when present, bounds the document as a whole and
    /// supplies its scale.
    pub(crate) fn start_pending(&mut self, cx: &mut Context<Markdown>) {
        self.pump(cx);
    }

    /// Shares one document's raster scale and concurrency slots across the
    /// block entities that render it. The live preview calls this for each
    /// block's [`Markdown`]; a standalone document keeps its own accounting.
    pub(crate) fn set_budget(&mut self, budget: Arc<EchartsRasterBudget>) {
        self.document_scale = budget.scale();
        self.budget = Some(budget);
    }

    /// Drops queued and in-flight entries for charts no longer in the document.
    fn retain_present(&mut self) {
        let cache = &self.cache;
        self.pending.retain(|key| cache.contains_key(key));
        // A chart dropped from the document gives its slot back immediately;
        // its task may still be unwinding, and `render_finished` is a no-op then.
        self.active.retain(|key| cache.contains_key(key));
    }

    /// Starts pending renders while the concurrency budget allows it.
    fn pump(&mut self, cx: &mut Context<Markdown>) {
        while self.active.len() < MAX_CONCURRENT_RENDERS {
            let Some(key) = self.pending.pop_front() else {
                break;
            };
            let Some(chart) = self.cache.get(&key).cloned() else {
                continue;
            };
            if chart.render_image.get().is_some() || chart.control.check().is_err() {
                continue;
            }
            self.active.insert(key.clone());
            let scale = self.document_scale.clamp(1.0, SMOOTH_SVG_SCALE_FACTOR);
            start_render(&key, &chart, scale, self.budget.clone(), cx);
        }
    }

    fn render_finished(&mut self, key: &EchartsCacheKey, cx: &mut Context<Markdown>) {
        self.active.remove(key);
        self.pump(cx);
    }

    #[cfg(test)]
    pub(crate) fn cached_charts(&self) -> impl Iterator<Item = &Arc<CachedEchartsChart>> {
        self.cache.values()
    }

    pub(crate) fn cancel_all(&mut self) {
        for cached in self.cache.values() {
            cached.control.cancel();
        }
    }
}

/// Device-pixel budget for one preview raster (16 Mi pixels ≈ 64 MiB BGRA).
const RASTER_PIXEL_BUDGET: f64 = 16_000_000.0;

/// Device-pixel budget shared by every chart raster in one document. A handful
/// of charts at 2x is cheap; a document with dozens of 800x500 blocks would
/// spend around half a minute of CPU on them, so the scale drops to fit the
/// budget. One 800x500 chart stays at 2x until roughly ten charts share it.
const DOCUMENT_RASTER_BUDGET: f64 = 16_000_000.0;

/// Raster scale for the whole document, from the CSS area of its charts.
fn document_raster_scale(css_pixels: f64) -> f32 {
    if css_pixels <= 0.0 {
        return SMOOTH_SVG_SCALE_FACTOR;
    }
    ((DOCUMENT_RASTER_BUDGET / css_pixels).sqrt() as f32).clamp(1.0, SMOOTH_SVG_SCALE_FACTOR)
}

/// The document scale, lowered further when one canvas would exceed the
/// per-raster budget. A 4096×4096 block at 2× would otherwise allocate roughly
/// 268 MiB per chart.
fn raster_scale(width: u32, height: u32, document_scale: f32) -> f32 {
    let css_pixels = f64::from(width) * f64::from(height);
    if css_pixels <= 0.0 {
        return document_scale;
    }
    let max_scale = (RASTER_PIXEL_BUDGET / css_pixels).sqrt() as f32;
    document_scale.min(max_scale)
}

pub(crate) struct CachedEchartsChart {
    pub(crate) render_image: Arc<OnceLock<anyhow::Result<Arc<RenderImage>>>>,
    control: OperationControl,
    task: Mutex<Option<Task<()>>>,
}

impl CachedEchartsChart {
    fn new() -> Self {
        Self {
            render_image: Arc::new(OnceLock::new()),
            control: OperationControl::with_cancel_flag(Arc::new(AtomicBool::new(false))),
            task: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn for_test(control: OperationControl) -> Self {
        Self {
            render_image: Arc::new(OnceLock::new()),
            control,
            task: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn failed_for_test(message: &str) -> Self {
        let render_image = Arc::new(OnceLock::new());
        let _ = render_image.set(Err(anyhow::anyhow!("{message}")));
        Self {
            render_image,
            control: OperationControl::default(),
            task: Mutex::new(None),
        }
    }

    /// The reason the render failed, as the fallback paints it, or `None` while
    /// the raster is missing or successful.
    pub(crate) fn failure(&self) -> Option<String> {
        self.render_image
            .get()
            .and_then(|result| result.as_ref().err().map(|error| format!("{error:#}")))
    }
}

/// Spawns one chart render. The caller owns the concurrency budget and only
/// calls this after reserving a slot.
fn start_render(
    key: &EchartsCacheKey,
    chart: &Arc<CachedEchartsChart>,
    document_scale: f32,
    budget: Option<Arc<EchartsRasterBudget>>,
    cx: &mut Context<Markdown>,
) {
    let contents = key.contents().clone();
    let appearance = if key.dark() {
        Appearance::Dark
    } else {
        Appearance::Light
    };
    let render_image = chart.render_image.clone();
    let control = chart.control.clone();
    let svg_renderer = cx.svg_renderer();
    let finished_key = key.clone();

    let task = cx.spawn(async move |this, cx| {
        // Wait for a document-wide slot before spending CPU. The wait costs
        // nothing, and it keeps a burst of blocks that scrolled into view
        // together from saturating the machine.
        let permit = match &budget {
            Some(budget) => Some(budget.acquire().await),
            None => None,
        };
        let value = cx
            .background_spawn(async move {
                let block = render_block(
                    contents.json.as_ref(),
                    BlockSpec {
                        width: contents.width as f32,
                        height: contents.height as f32,
                    },
                    appearance,
                    &control,
                )
                .map_err(|error| anyhow::anyhow!("{error}"))?;
                for diagnostic in &block.diagnostics {
                    log::warn!(
                        "echarts: {} at {}: {}",
                        diagnostic.code,
                        diagnostic.path,
                        diagnostic.message
                    );
                }
                let tree = svg_renderer
                    .parse_svg(block.svg.as_bytes())
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                svg_renderer
                    .render_parsed(
                        &tree,
                        raster_scale(contents.width, contents.height, document_scale),
                    )
                    .map_err(|error| anyhow::anyhow!("{error}"))
            })
            .await;
        drop(permit);
        render_image.set(value).ok();
        this.update(cx, |markdown, cx| {
            markdown.echarts_state.render_finished(&finished_key, cx);
            cx.notify();
        })
        .ok();
    });
    if let Ok(mut slot) = chart.task.lock() {
        *slot = Some(task);
    }
}

/// What the paint path can show for one cache entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EchartsPaintState {
    /// The background render has not finished yet.
    Pending,
    /// A raster is ready.
    Image,
    /// The render failed; show the source instead.
    Source,
}

impl EchartsPaintState {
    pub(crate) fn of(cached: Option<&Arc<CachedEchartsChart>>) -> Self {
        match cached.and_then(|cached| cached.render_image.get()) {
            None => Self::Pending,
            Some(Ok(_)) => Self::Image,
            Some(Err(_)) => Self::Source,
        }
    }
}

/// Paints one parsed chart: the raster once ready, an empty reserved canvas
/// while it renders, or its source after a fatal error.
pub(crate) fn render_echarts_chart(
    parsed: &ParsedEchartsChart,
    state: &EchartsState,
    style: &MarkdownStyle,
    source_offset: usize,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if let Some(error) = &parsed.error {
        log::warn!("echarts: {} at {}", error, source_offset);
        return render_echarts_code_view(
            &parsed.display_source,
            Some(error.as_ref()),
            parsed.contents.height,
            source_offset,
            style,
            cx,
        );
    }

    let dark = !cx.theme().appearance.is_light();
    let key = EchartsCacheKey::new(parsed.contents.clone(), dark);
    let cached = state.cache.get(&key);

    match EchartsPaintState::of(cached) {
        EchartsPaintState::Image => {
            let Some(Ok(image)) = cached.and_then(|cached| cached.render_image.get()) else {
                return render_echarts_code_view(
                    &parsed.contents.json,
                    None,
                    parsed.contents.height,
                    source_offset,
                    style,
                    cx,
                );
            };
            let image_element = img(ImageSource::Render(image.clone()))
                .with_fallback(|| Label::new("Failed to load ECharts chart").into_any_element());
            echarts_body(parsed.contents.height, source_offset, style)
                .child(
                    image_element
                        .w(px(parsed.contents.width as f32))
                        .h(px(parsed.contents.height as f32)),
                )
                .into_any_element()
        }
        // Showing the JSON while the raster is in flight makes every chart
        // flash its source when it scrolls into view. The canvas height is
        // already reserved, so an empty panel reads as the chart arriving
        // rather than the block changing its mind.
        EchartsPaintState::Pending => {
            echarts_body(parsed.contents.height, source_offset, style).into_any_element()
        }
        EchartsPaintState::Source => {
            // The render itself failed (for example invalid JSON); the cache
            // holds the reason, which is otherwise only in the log.
            let message = cached.and_then(|cached| cached.failure());
            render_echarts_code_view(
                &parsed.contents.json,
                message.as_deref(),
                parsed.contents.height,
                source_offset,
                style,
                cx,
            )
        }
    }
}

/// The block body always reserves the chart's canvas height, including while it
/// renders or after a fatal error. A pending block that grew to the full source
/// height and shrank back to the image would force an editor block resize for
/// every completion; a burst of those exceeds the editor's prepaint depth limit.
///
/// The rendered body is not scrollable: it holds the chart exactly, and a
/// scrollable child would swallow the wheel events meant for the preview.
fn echarts_body(height: u32, source_offset: usize, style: &MarkdownStyle) -> Stateful<Div> {
    let mut container = div()
        .id(ElementId::named_usize("echarts-chart-body", source_offset))
        .w_full()
        .h(px(height as f32));
    container.style().refine(&style.code_block);
    container
}

/// The source fallback is scrollable: the JSON is taller than the canvas it
/// reserves, and readers still need to inspect it.
fn echarts_source_body(height: u32, source_offset: usize, style: &MarkdownStyle) -> Stateful<Div> {
    echarts_body(height, source_offset, style)
        .overflow_x_scroll()
        .overflow_y_scroll()
}

/// The text a failing block paints: the blocking diagnostic, a blank line,
/// then the block source. Returns the text and the byte range to tint with the
/// error color. Split out from the element so a test can read the exact string
/// the preview shows — a child text element is not part of a markdown line.
fn echarts_fallback_text(
    source: &str,
    diagnostic: Option<&str>,
) -> (SharedString, Option<Range<usize>>) {
    match diagnostic {
        Some(diagnostic) => (
            SharedString::from(format!("{diagnostic}\n\n{source}")),
            Some(0..diagnostic.len()),
        ),
        None => (SharedString::from(source), None),
    }
}

/// Paints the block source, after the diagnostic that stopped the render. The
/// message is part of the same text so the fallback stays one scrollable code
/// view, and so a test can read it back from the rendered lines. The message is
/// tinted with the theme's error color; without it a broken block would show
/// nothing but its own source, which is indistinguishable from a block that has
/// not rendered yet.
fn render_echarts_code_view(
    json: &SharedString,
    diagnostic: Option<&str>,
    height: u32,
    source_offset: usize,
    style: &MarkdownStyle,
    cx: &App,
) -> AnyElement {
    let body = echarts_source_body(height, source_offset, style);
    let (text, highlight) = echarts_fallback_text(json.as_ref(), diagnostic);
    let Some(range) = highlight else {
        return body.child(StyledText::new(text)).into_any_element();
    };

    let highlight = HighlightStyle {
        color: Some(cx.theme().status().error),
        ..Default::default()
    };
    body.child(
        StyledText::new(text).with_default_highlights(&TextStyle::default(), [(range, highlight)]),
    )
    .into_any_element()
}

/// Collects closed `echarts` fences and spliced divs keyed by their source offset.
pub(crate) fn extract_echarts_charts(
    source: &str,
    events: &[(Range<usize>, MarkdownEvent)],
    divs: &[echan_suzuri::ChartBlock],
    base_dir: Option<&Path>,
) -> BTreeMap<usize, ParsedEchartsChart> {
    let mut charts = BTreeMap::default();

    for (source_range, event) in events {
        let MarkdownEvent::Start(MarkdownTag::CodeBlock { kind, metadata }) = event else {
            continue;
        };
        if !metadata.is_fenced_closed {
            continue;
        }
        let CodeBlockKind::FencedLang(info) = kind else {
            continue;
        };
        let Some(fence_spec) = echan_suzuri::parse_fence_info(info.as_ref()) else {
            continue;
        };

        let div = divs
            .iter()
            .find(|div| div.range.start == source_range.start);
        let (json, error, display_source, spec) = match div {
            Some(div) => {
                let (json, error, display_source) = div_source(source, div, base_dir);
                (json, error, display_source, div.spec)
            }
            None => (
                source[metadata.content_range.clone()]
                    .trim_suffix('\n')
                    .to_string(),
                None,
                SharedString::from(&source[metadata.content_range.clone()]),
                fence_spec,
            ),
        };

        charts.insert(
            source_range.start,
            ParsedEchartsChart {
                content_range: metadata.content_range.clone(),
                contents: ParsedEchartsChartContents {
                    json: json.into(),
                    width: spec.width.round() as u32,
                    height: spec.height.round() as u32,
                },
                error,
                display_source,
            },
        );
    }

    charts
}

/// Resolves one div to its option document, or to an error plus display source.
fn div_source(
    source: &str,
    div: &echan_suzuri::ChartBlock,
    base_dir: Option<&Path>,
) -> (String, Option<SharedString>, SharedString) {
    let display_source = SharedString::from(&source[div.range.clone()]);
    let body = source[div.content_range.clone()].trim().to_string();

    if div.attributes.get("external").is_none() {
        return (body, None, display_source);
    }

    let Some(base_dir) = base_dir else {
        let error = Diagnostic::new(
            "source.no-base-dir",
            Severity::Warning,
            format!("block@{}", div.line),
            "external sources need a document directory",
        );
        log::warn!("echarts: {} at {}", error.message, error.path);
        let message = format!("{}: {}", error.code, error.message);
        return (body, Some(SharedString::from(message)), display_source);
    };

    match echan_suzuri::load_chart(source, div, base_dir, &SourceLimits::default()) {
        Ok(loaded) => {
            for diagnostic in &loaded.diagnostics {
                log::warn!(
                    "echarts: {} at {}: {}",
                    diagnostic.code,
                    diagnostic.path,
                    diagnostic.message
                );
            }
            (loaded.option_json, None, display_source)
        }
        Err(diagnostics) => {
            let message = diagnostics
                .iter()
                .map(|diagnostic| {
                    log::warn!(
                        "echarts: {} at {}: {}",
                        diagnostic.code,
                        diagnostic.path,
                        diagnostic.message
                    );
                    format!(
                        "{}: {}: {}",
                        diagnostic.code, diagnostic.path, diagnostic.message
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            (body, Some(SharedString::from(message)), display_source)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EchartsCacheKey, EchartsPaintState, EchartsRasterBudget, EchartsState,
        extract_echarts_charts,
    };
    use crate::echarts::CachedEchartsChart;
    use crate::parser::MarkdownEvent;
    use echan_suzuri::OperationControl;
    use gpui::SMOOTH_SVG_SCALE_FACTOR;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn the_fallback_leads_with_the_diagnostic() {
        let (text, highlight) = super::echarts_fallback_text(
            ":::: {.echarts external=\"./absent.s2p\"}\n::::",
            Some("source.file-not-found: block@3: cannot open ./absent.s2p"),
        );
        assert_eq!(
            text.as_ref(),
            "source.file-not-found: block@3: cannot open ./absent.s2p\n\n\
             :::: {.echarts external=\"./absent.s2p\"}\n::::"
        );
        let highlight = highlight.expect("the diagnostic is tinted");
        assert_eq!(
            &text[highlight],
            "source.file-not-found: block@3: cannot open ./absent.s2p"
        );
    }

    #[test]
    fn the_fallback_without_a_diagnostic_is_the_source() {
        let (text, highlight) = super::echarts_fallback_text("{\"series\":[]}", None);
        assert_eq!(text.as_ref(), "{\"series\":[]}");
        assert!(highlight.is_none());
    }

    #[test]
    fn extracts_a_closed_echarts_fence() {
        let source = "before\n```echarts 640x400\n{\"series\":[]}\n```\nafter\n";
        let events = crate::parser::parse_markdown_with_options(source, false, false, false).events;
        let charts = extract_echarts_charts(source, &events, &[], None);
        let (_, chart) = charts.iter().next().expect("one chart");
        assert_eq!(
            source[chart.content_range.clone()].trim(),
            r#"{"series":[]}"#
        );
        assert_eq!(chart.contents.width, 640);
        assert_eq!(chart.contents.height, 400);
    }

    #[test]
    fn ignores_other_languages_and_unclosed_fences() {
        let source = "```mermaid\ngraph TD; A-->B\n```\n```echarts\n{\"series\":[]}\n";
        let events = crate::parser::parse_markdown_with_options(source, false, false, false).events;
        assert!(extract_echarts_charts(source, &events, &[], None).is_empty());
    }

    fn parse_with_divs(source: &str) -> crate::parser::ParsedMarkdownData {
        crate::parser::parse_markdown_with_echarts(source, false, false, false)
    }

    #[test]
    fn extracts_an_inline_div_and_hides_its_text() {
        let source =
            "before\n\n::: {.echarts width=640 height=400}\n{\"series\":[]}\n:::\n\nafter\n";
        let parsed = parse_with_divs(source);
        assert_eq!(parsed.echarts_divs.len(), 1);
        let charts = extract_echarts_charts(source, &parsed.events, &parsed.echarts_divs, None);
        let (_, chart) = charts.iter().next().expect("one chart");
        assert!(chart.error.is_none(), "{:?}", chart.error);
        assert_eq!(chart.contents.json, "{\"series\":[]}");
        assert_eq!((chart.contents.width, chart.contents.height), (640, 400));

        let div = &parsed.echarts_divs[0];
        assert!(
            !parsed.events.iter().any(|(range, event)| {
                matches!(event, MarkdownEvent::Text)
                    && range.start < div.range.end
                    && range.end > div.range.start
            }),
            "the div must not render as prose"
        );
    }

    #[test]
    fn resolves_an_external_div_relative_to_the_document() {
        let dir = std::env::temp_dir().join(format!(
            "echan-markdown-div-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let json = "{\"xAxis\":{\"type\":\"category\",\"data\":[\"a\"]},\"yAxis\":{\"type\":\"value\"},\"series\":[]}";
        std::fs::write(dir.join("line.json"), json).expect("write option");

        let source = ":::: {.echarts external=\"./line.json\"}\n::::\n";
        let parsed = parse_with_divs(source);
        assert_eq!(parsed.echarts_divs.len(), 1);
        let charts =
            extract_echarts_charts(source, &parsed.events, &parsed.echarts_divs, Some(&dir));
        let (_, chart) = charts.iter().next().expect("one chart");
        assert!(chart.error.is_none(), "{:?}", chart.error);
        assert_eq!(chart.contents.json.as_ref(), json);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_external_file_keeps_the_block_source() {
        let source = ":::: {.echarts external=\"./absent.json\"}\n::::\n";
        let parsed = parse_with_divs(source);
        let charts = extract_echarts_charts(
            source,
            &parsed.events,
            &parsed.echarts_divs,
            Some(Path::new("/nonexistent")),
        );
        let (_, chart) = charts.iter().next().expect("one chart");
        let error = chart.error.as_ref().expect("missing file error");
        assert!(error.contains("source.file-not-found"), "{error}");
        assert_eq!(
            chart.display_source.as_ref(),
            ":::: {.echarts external=\"./absent.json\"}\n::::\n"
        );
    }

    #[test]
    fn an_external_div_without_a_document_directory_reports_it() {
        let source = ":::: {.echarts external=\"./line.json\"}\n::::\n";
        let parsed = parse_with_divs(source);
        let charts = extract_echarts_charts(source, &parsed.events, &parsed.echarts_divs, None);
        let (_, chart) = charts.iter().next().expect("one chart");
        let error = chart.error.as_ref().expect("no base dir");
        assert!(error.contains("document directory"), "{error}");
    }

    #[test]
    fn a_div_inside_a_code_fence_is_not_a_chart() {
        let source = "```\n::: {.echarts}\n{\"series\":[]}\n:::\n```\n";
        assert!(parse_with_divs(source).echarts_divs.is_empty());
    }

    #[test]
    fn a_short_closer_leaves_the_div_open() {
        let source = ":::: {.echarts}\n{\"series\":[]}\n:::\n";
        let scan = echan_suzuri::scan_echarts_divs(source);
        assert_eq!(scan.blocks.len(), 1);
        assert_eq!(scan.diagnostics.len(), 1, "{:#?}", scan.diagnostics);
        assert_eq!(scan.diagnostics[0].code, "source.div-unclosed");
        assert_eq!(parse_with_divs(source).echarts_divs.len(), 1);
    }

    #[test]
    fn cache_key_separates_appearances() {
        let contents = super::ParsedEchartsChartContents {
            json: "{}".into(),
            width: 800,
            height: 500,
        };
        assert_ne!(
            EchartsCacheKey::new(contents.clone(), false),
            EchartsCacheKey::new(contents, true)
        );
    }

    #[test]
    fn raster_scale_respects_the_pixel_budget() {
        assert_eq!(super::raster_scale(800, 500, 2.0), 2.0);
        assert!(super::raster_scale(4096, 4096, 2.0) < 1.0);
        // The document scale is an upper bound; the per-canvas budget can lower it.
        assert_eq!(super::raster_scale(800, 500, 1.0), 1.0);
    }

    #[test]
    fn document_raster_scale_follows_chart_count() {
        // A single 800x500 chart keeps the 2x oversampling.
        assert_eq!(
            super::document_raster_scale(800.0 * 500.0),
            gpui::SMOOTH_SVG_SCALE_FACTOR
        );
        // Twenty-six charts share the budget and drop below 2x.
        let many = super::document_raster_scale(26.0 * 800.0 * 500.0);
        assert!(many < gpui::SMOOTH_SVG_SCALE_FACTOR);
        assert!(many > 1.0);
        // A very large document never goes below one device pixel per CSS pixel.
        assert_eq!(super::document_raster_scale(26.0 * 4096.0 * 4096.0), 1.0);
        assert_eq!(
            super::document_raster_scale(0.0),
            gpui::SMOOTH_SVG_SCALE_FACTOR
        );
    }

    #[test]
    fn paint_state_maps_cache_entries() {
        let key = EchartsCacheKey::new(
            super::ParsedEchartsChartContents {
                json: "{}".into(),
                width: 800,
                height: 500,
            },
            false,
        );
        assert_eq!(EchartsPaintState::of(None), EchartsPaintState::Pending);
        let failed = CachedEchartsChart::failed_for_test("boom");
        assert_eq!(
            EchartsPaintState::of(Some(&Arc::new(failed))),
            EchartsPaintState::Source
        );
        let _ = key;
    }

    #[test]
    fn cancel_all_stops_cached_renders() {
        let mut state = EchartsState::default();
        let control = OperationControl::with_cancel_flag(Arc::new(AtomicBool::new(false)));
        let key = EchartsCacheKey::new(
            super::ParsedEchartsChartContents {
                json: "{}".into(),
                width: 800,
                height: 500,
            },
            false,
        );
        state
            .cache
            .insert(key, Arc::new(CachedEchartsChart::for_test(control.clone())));
        state.cancel_all();
        assert!(control.check().is_err());
    }

    #[test]
    fn dropped_charts_release_render_slots() {
        let mut state = EchartsState::default();
        let key = EchartsCacheKey::new(
            super::ParsedEchartsChartContents {
                json: "{}".into(),
                width: 800,
                height: 500,
            },
            false,
        );
        state
            .cache
            .insert(key.clone(), Arc::new(CachedEchartsChart::new()));
        state.active.insert(key.clone());
        state.pending.push_back(key);

        // The document no longer carries the chart: the cache entry disappears
        // while its render may still be unwinding.
        state.cache.clear();
        state.retain_present();

        assert!(
            state.active.is_empty(),
            "a cancelled render must free its slot"
        );
        assert!(state.pending.is_empty());
    }

    #[test]
    fn shared_budget_scales_by_the_whole_document() {
        let budget = EchartsRasterBudget::new();
        assert_eq!(budget.scale(), SMOOTH_SVG_SCALE_FACTOR);
        budget.set_total_css_pixels(26.0 * 800.0 * 500.0);
        assert!(
            (budget.scale() - 1.24).abs() < 0.01,
            "a deck-sized document drops below 2x, got {}",
            budget.scale()
        );
        budget.set_total_css_pixels(1.0e12);
        assert_eq!(budget.scale(), 1.0, "the scale never falls below one");
    }

    #[test]
    fn a_block_with_a_budget_adopts_the_document_scale() {
        let budget = EchartsRasterBudget::new();
        budget.set_total_css_pixels(26.0 * 800.0 * 500.0);
        let mut state = EchartsState::default();
        state.set_budget(budget.clone());
        assert!((state.document_scale - budget.scale()).abs() < f32::EPSILON);
    }
}
