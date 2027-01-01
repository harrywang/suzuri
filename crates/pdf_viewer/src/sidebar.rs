use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, DragMoveEvent, EntityId, IntoElement, ListAlignment, ListOffset,
    ListState, RenderImage, SharedString, Task, Window, deferred, img, list,
};
use ui::{Disclosure, IconButtonShape, Tooltip, WithScrollbar, prelude::*};
use util::ResultExt;

use super::pdf_renderer::{self, PageDimensions, PdfOutlineEntry};
use super::{PdfViewer, ToggleSidebar};

const SIDEBAR_WIDTH: f32 = 224.0;
const MIN_SIDEBAR_WIDTH: f32 = 96.0;
const MAX_SIDEBAR_RATIO: f32 = 0.6;
const THUMBNAIL_WIDTH: f32 = 160.0;
const THUMBNAIL_HEIGHT: f32 = 200.0;
const THUMBNAIL_CACHE_LIMIT: usize = 32;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SidebarMode {
    #[default]
    Outline,
    Thumbnails,
}

struct ThumbnailRequest {
    page: usize,
    scale: f32,
}

type ThumbnailResult = (usize, Result<Arc<RenderImage>, String>);

#[derive(Clone)]
pub(super) struct SidebarResize {
    viewer_id: EntityId,
}

#[derive(Clone, Default)]
struct OutlineSnapshot {
    collapsed: Vec<Vec<String>>,
    anchor: Option<(Vec<String>, gpui::Pixels)>,
}

fn outline_paths(entries: &[PdfOutlineEntry]) -> Vec<Vec<String>> {
    let mut path = Vec::new();
    entries
        .iter()
        .map(|entry| {
            path.truncate(entry.depth);
            path.push(entry.title.clone());
            path.clone()
        })
        .collect()
}

fn unique_outline_paths(paths: &[Vec<String>]) -> HashMap<Vec<String>, Option<usize>> {
    // Recompilation changes object IDs and indices. Ambiguous title paths must
    // not restore a different section's collapsed state or scroll position.
    let mut unique = HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        unique
            .entry(path.clone())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(index));
    }
    unique
}

#[derive(Default)]
pub(super) struct PdfSidebar {
    pub(super) open: bool,
    width: Option<gpui::Pixels>,
    mode: SidebarMode,
    outline_fallback: bool,
    collapsed: HashSet<usize>,
    outline: Option<Vec<PdfOutlineEntry>>,
    outline_task: Option<Task<()>>,
    outline_error: Option<SharedString>,
    reload_outline: Option<OutlineSnapshot>,
    reload_thumbnail: Option<ListOffset>,
    pub(super) metadata_pending: bool,
    outline_scroll: Option<ListState>,
    visible_outline: Vec<usize>,
    thumbnail_scroll: Option<ListState>,
    thumbnail_range: Range<usize>,
    thumbnails: HashMap<usize, Arc<RenderImage>>,
    thumbnail_order: VecDeque<usize>,
    thumbnail_sender: Option<smol::channel::Sender<ThumbnailRequest>>,
    thumbnail_task: Option<Task<()>>,
    thumbnail_pending: Option<usize>,
    thumbnail_error: Option<SharedString>,
}

impl PdfSidebar {
    pub(super) fn clone_for_split(&self) -> Self {
        Self {
            open: self.open,
            width: self.width,
            mode: self.mode,
            outline_fallback: self.outline_fallback,
            collapsed: self.collapsed.clone(),
            outline: self.outline.clone(),
            reload_outline: self.reload_outline.clone(),
            reload_thumbnail: self.reload_thumbnail,
            metadata_pending: self.metadata_pending,
            ..Self::default()
        }
    }

    fn stop_thumbnails(&mut self) {
        self.thumbnail_sender = None;
        self.thumbnail_task = None;
        self.thumbnail_pending = None;
    }

    pub(super) fn clear_document(&mut self, cx: &mut App) {
        self.reload_outline = None;
        self.reload_thumbnail = None;
        self.metadata_pending = false;
        self.stop_thumbnails();
        self.outline_task = None;
        self.outline = None;
        self.outline_error = None;
        for (_, image) in self.thumbnails.drain() {
            cx.drop_image(image, None);
        }
        self.thumbnail_order.clear();
        self.thumbnail_error = None;
        self.thumbnail_range = 0..0;
        self.thumbnail_scroll = None;
        self.outline_scroll = None;
        self.visible_outline.clear();
        self.collapsed.clear();
    }

    pub(super) fn prepare_reload(&mut self, cx: &mut App) {
        let outline =
            if let Some(entries) = self.outline.as_ref().filter(|entries| !entries.is_empty()) {
                let paths = outline_paths(entries);
                let unique = unique_outline_paths(&paths);
                let collapsed = self
                    .collapsed
                    .iter()
                    .filter_map(|index| {
                        let path = paths.get(*index)?;
                        (unique.get(path) == Some(&Some(*index))).then(|| path.clone())
                    })
                    .collect();
                let anchor = self.outline_scroll.as_ref().and_then(|state| {
                    let offset = state.logical_scroll_top();
                    let index = *self.visible_outline.get(offset.item_ix)?;
                    let path = paths.get(index)?;
                    (unique.get(path) == Some(&Some(index)))
                        .then(|| (path.clone(), offset.offset_in_item))
                });
                Some(OutlineSnapshot { collapsed, anchor })
            } else {
                self.reload_outline.take()
            };
        let thumbnail = if self.metadata_pending {
            self.reload_thumbnail.take()
        } else {
            self.thumbnail_scroll
                .as_ref()
                .map(ListState::logical_scroll_top)
                .or(self.reload_thumbnail.take())
        };
        self.clear_document(cx);
        self.reload_outline = outline;
        self.reload_thumbnail = thumbnail;
        self.metadata_pending = true;
    }

    fn restore_outline(&mut self, entries: Vec<PdfOutlineEntry>) {
        // Multi-pass compilers can publish an empty outline before the final
        // PDF. Keep the last usable snapshot until bookmarks return.
        if entries.is_empty() {
            self.outline = Some(entries);
            return;
        }
        if let Some(snapshot) = self.reload_outline.take() {
            let paths = outline_paths(&entries);
            let unique = unique_outline_paths(&paths);
            self.collapsed = snapshot
                .collapsed
                .iter()
                .filter_map(|path| unique.get(path).copied().flatten())
                .collect();
            let visible = visible_outline_entries(&entries, &self.collapsed);
            let state = ListState::new(visible.len(), ListAlignment::Top, px(100.0)).measure_all();
            if let Some((mut path, offset)) = snapshot.anchor {
                let mut exact = true;
                while !path.is_empty() {
                    if let Some(Some(index)) = unique.get(&path)
                        && let Some(item_ix) = visible.iter().position(|visible| visible == index)
                    {
                        state.scroll_to(ListOffset {
                            item_ix,
                            offset_in_item: if exact { offset } else { px(0.0) },
                        });
                        break;
                    }
                    path.pop();
                    exact = false;
                }
            }
            self.visible_outline = visible;
            self.outline_scroll = Some(state);
        }
        self.outline = Some(entries);
    }

    fn touch_thumbnail(&mut self, page: usize) {
        self.thumbnail_order.retain(|cached| *cached != page);
        self.thumbnail_order.push_back(page);
    }

    fn insert_thumbnail(&mut self, page: usize, image: Arc<RenderImage>, cx: &mut App) {
        if let Some(previous) = self.thumbnails.insert(page, image) {
            cx.drop_image(previous, None);
        }
        self.touch_thumbnail(page);
        self.trim_thumbnails(cx);
    }

    fn trim_thumbnails(&mut self, cx: &mut App) {
        while self.thumbnails.len() > THUMBNAIL_CACHE_LIMIT {
            // A viewport can contain more than the normal cache limit. Evicting
            // visible pages would make their render requests repeat indefinitely.
            let Some(position) = self
                .thumbnail_order
                .iter()
                .position(|page| !self.thumbnail_range.contains(page))
            else {
                break;
            };
            let Some(oldest) = self.thumbnail_order.remove(position) else {
                break;
            };
            if let Some(image) = self.thumbnails.remove(&oldest) {
                cx.drop_image(image, None);
            }
        }
    }
}

fn visible_outline_entries(entries: &[PdfOutlineEntry], collapsed: &HashSet<usize>) -> Vec<usize> {
    let mut hidden_below = None;
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            if hidden_below.is_some_and(|depth| entry.depth > depth) {
                return None;
            }
            hidden_below = collapsed.contains(&index).then_some(entry.depth);
            Some(index)
        })
        .collect()
}

fn thumbnail_scale(dimensions: &PageDimensions) -> f32 {
    (THUMBNAIL_WIDTH / dimensions.width.max(1.0)).min(THUMBNAIL_HEIGHT / dimensions.height.max(1.0))
        * 2.0
}

impl PdfViewer {
    fn load_outline(&mut self, cx: &mut Context<Self>) {
        let bytes = self.pdf_item.read(cx).pdf_bytes().clone();
        let task = cx.background_spawn(async move { pdf_renderer::parse_outline(&bytes) });
        self.receive_outline(task, cx);
    }

    fn receive_outline(
        &mut self,
        task: Task<anyhow::Result<Vec<PdfOutlineEntry>>>,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.outline_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(outline) => {
                        let empty = outline.is_empty();
                        this.sidebar.restore_outline(outline);
                        if empty && this.sidebar.mode == SidebarMode::Outline {
                            this.change_sidebar_mode(SidebarMode::Thumbnails, cx);
                            this.sidebar.outline_fallback = true;
                        } else if !empty && this.sidebar.outline_fallback {
                            this.sidebar.outline_fallback = false;
                            this.change_sidebar_mode(SidebarMode::Outline, cx);
                        }
                    }
                    Err(error) => {
                        log::error!("pdf_viewer: failed to load outline: {error:#}");
                        this.sidebar.outline_error = Some("Could not load PDF outline".into());
                    }
                }
                cx.notify();
            })
            .log_err();
        }));
    }

    pub(super) fn toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.open = !self.sidebar.open;
        if !self.sidebar.open {
            self.sidebar.stop_thumbnails();
        } else if self.sidebar.mode == SidebarMode::Thumbnails
            && self.sidebar.thumbnail_scroll.is_none()
            && self.sidebar.reload_thumbnail.is_none()
        {
            let width = f32::from(self.scroll_handle.bounds().size.width);
            let page = self.current_page(width);
            self.thumbnail_list_state().scroll_to(ListOffset {
                item_ix: page,
                offset_in_item: px(0.0),
            });
        }
        self.notify_sidebar_layout_changed(window, cx);
    }

    fn notify_sidebar_layout_changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        // Next-frame callbacks run before layout; wait another frame so the
        // scroll handle has the new width when the reading position is restored.
        cx.on_next_frame(window, |_, window, cx| {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        });
    }

    pub(super) fn resize_sidebar(
        &mut self,
        event: &DragMoveEvent<SidebarResize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.drag(cx).viewer_id != cx.entity_id() || !self.sidebar.open {
            return;
        }
        let maximum = (f32::from(event.bounds.size.width) * MAX_SIDEBAR_RATIO).max(1.0);
        let minimum = MIN_SIDEBAR_WIDTH.min(maximum);
        let width =
            px(f32::from(event.event.position.x - event.bounds.left()).clamp(minimum, maximum));
        if self.sidebar.width != Some(width) {
            self.sidebar.width = Some(width);
            self.notify_sidebar_layout_changed(window, cx);
        }
    }

    fn set_sidebar_mode(&mut self, mode: SidebarMode, cx: &mut Context<Self>) {
        if mode == SidebarMode::Outline && self.sidebar.outline.as_ref().is_some_and(Vec::is_empty)
        {
            return;
        }
        // Clicking the already-selected thumbnail button is still an explicit
        // choice, so it must cancel an automatic return to the outline.
        self.sidebar.outline_fallback = false;
        self.change_sidebar_mode(mode, cx);
    }

    fn change_sidebar_mode(&mut self, mode: SidebarMode, cx: &mut Context<Self>) {
        if self.sidebar.mode == mode
            || (mode == SidebarMode::Outline
                && self.sidebar.outline.as_ref().is_some_and(Vec::is_empty))
        {
            return;
        }
        self.sidebar.mode = mode;
        self.sidebar.stop_thumbnails();
        if mode == SidebarMode::Thumbnails
            && self.sidebar.thumbnail_scroll.is_none()
            && self.sidebar.reload_thumbnail.is_none()
        {
            let width = f32::from(self.scroll_handle.bounds().size.width);
            let page = self.current_page(width);
            self.thumbnail_list_state().scroll_to(ListOffset {
                item_ix: page,
                offset_in_item: px(0.0),
            });
        }
        cx.notify();
    }

    fn collapse_outline(&mut self, cx: &mut Context<Self>) {
        let Some(outline) = self.sidebar.outline.as_ref() else {
            return;
        };
        self.sidebar.collapsed = outline
            .iter()
            .zip(outline.iter().skip(1))
            .enumerate()
            .filter_map(|(index, (entry, next))| (entry.depth < next.depth).then_some(index))
            .collect();
        if let Some(state) = &self.sidebar.outline_scroll {
            // The scrollbar retains this handle, so reset the position without replacing it.
            state.scroll_to(ListOffset::default());
        }
        cx.notify();
    }

    pub(super) fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = self.sidebar.mode;
        let no_outline = self.sidebar.outline.as_ref().is_some_and(Vec::is_empty);
        let viewer_id = cx.entity_id();
        if self.metadata.is_some()
            && !self.sidebar.metadata_pending
            && self.sidebar.outline.is_none()
            && self.sidebar.outline_task.is_none()
            && self.sidebar.outline_error.is_none()
        {
            self.load_outline(cx);
        }
        let body = if self.metadata.is_none() || self.sidebar.metadata_pending {
            div()
                .p_3()
                .child(Label::new("Loading…").color(Color::Muted))
                .into_any_element()
        } else if mode == SidebarMode::Outline {
            self.render_outline(window, cx)
        } else {
            self.render_thumbnails(window, cx)
        };
        v_flex()
            .id("pdf-navigation-sidebar")
            .debug_selector(|| "pdf-navigation-sidebar".into())
            .relative()
            .w(self.sidebar.width.unwrap_or(px(SIDEBAR_WIDTH)))
            .max_w(gpui::relative(MAX_SIDEBAR_RATIO))
            .flex_none()
            .h_full()
            .min_h_0()
            .border_r_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().editor_background)
            .child(
                h_flex()
                    .w_full()
                    .p_2()
                    .gap_1()
                    .child(
                        IconButton::new("pdf-outline-tab", IconName::ListTree)
                            .shape(IconButtonShape::Square)
                            .icon_size(IconSize::Small)
                            .aria_label("Outline")
                            .disabled(no_outline)
                            .tooltip(Tooltip::text(if no_outline {
                                "This PDF has no outline"
                            } else {
                                "Outline"
                            }))
                            .toggle_state(mode == SidebarMode::Outline)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_sidebar_mode(SidebarMode::Outline, cx)
                            })),
                    )
                    .child(
                        IconButton::new("pdf-thumbnails-tab", IconName::Image)
                            .shape(IconButtonShape::Square)
                            .icon_size(IconSize::Small)
                            .aria_label("Page thumbnails")
                            .tooltip(Tooltip::text("Page thumbnails"))
                            .toggle_state(mode == SidebarMode::Thumbnails)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_sidebar_mode(SidebarMode::Thumbnails, cx)
                            })),
                    )
                    .when(mode == SidebarMode::Outline, |header| {
                        header.child(div().flex_1()).child(
                            div()
                                .debug_selector(|| "pdf-collapse-outline".into())
                                .child(
                                    IconButton::new("pdf-collapse-outline", IconName::ListCollapse)
                                        .shape(IconButtonShape::Square)
                                        .icon_size(IconSize::Small)
                                        .aria_label("Collapse all outline entries")
                                        .tooltip(Tooltip::text("Collapse all outline entries"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.collapse_outline(cx);
                                        })),
                                ),
                        )
                    }),
            )
            .child(body)
            .child(deferred(
                div()
                    .id("pdf-sidebar-resize-handle")
                    .debug_selector(|| "pdf-sidebar-resize-handle".into())
                    .absolute()
                    .top_0()
                    .right(px(-4.0))
                    .w(px(8.0))
                    .h_full()
                    .cursor_col_resize()
                    .block_mouse_except_scroll()
                    .on_drag(SidebarResize { viewer_id }, |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| gpui::Empty)
                    }),
            ))
            .into_any_element()
    }

    fn render_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(error) = self.sidebar.outline_error.clone() {
            return v_flex()
                .p_3()
                .gap_1()
                .child(Label::new(error).color(Color::Error))
                .child(
                    Button::new("pdf-retry-outline", "Retry").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.sidebar.outline_task = None;
                            this.sidebar.outline_error = None;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element();
        }
        if self.sidebar.outline.is_none() {
            return div()
                .p_3()
                .child(Label::new("Loading outline…").color(Color::Muted))
                .into_any_element();
        }
        let entries = self.sidebar.outline.as_deref().unwrap_or_default();
        let visible = visible_outline_entries(entries, &self.sidebar.collapsed);
        if visible.is_empty() {
            return div()
                .p_3()
                .child(
                    Label::new("No outline available")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element();
        }
        let state = self.sidebar.outline_scroll.get_or_insert_with(|| {
            ListState::new(visible.len(), ListAlignment::Top, px(100.0)).measure_all()
        });
        if self.sidebar.visible_outline != visible {
            let offset = state.logical_scroll_top();
            let anchor = self
                .sidebar
                .visible_outline
                .get(offset.item_ix)
                .and_then(|previous| {
                    visible
                        .iter()
                        .rposition(|index| index <= previous)
                        .map(|item_ix| ListOffset {
                            item_ix,
                            offset_in_item: if visible.get(item_ix) == Some(previous) {
                                offset.offset_in_item
                            } else {
                                px(0.0)
                            },
                        })
                });
            state.reset(visible.len());
            if let Some(anchor) = anchor {
                state.scroll_to(anchor);
            }
            self.sidebar.visible_outline.clone_from(&visible);
        }
        let state = state.clone();
        div()
            .flex_1()
            .min_h_0()
            .child(
                list(
                    state.clone(),
                    cx.processor(move |this, row: usize, _, cx| {
                        let entry = visible.get(row).and_then(|&index| {
                            this.sidebar.outline.as_ref().and_then(|outline| {
                                outline.get(index).map(|entry| (index, entry.clone()))
                            })
                        });
                        let Some((index, entry)) = entry else {
                            return div().into_any_element();
                        };
                        let entries = this.sidebar.outline.as_deref().unwrap_or_default();
                        let has_children = entries
                            .get(index + 1)
                            .is_some_and(|next| next.depth > entry.depth);
                        let expanded = !this.sidebar.collapsed.contains(&index);
                        let title = entry.title.clone();
                        h_flex()
                            .id(("pdf-outline-entry", index))
                            .w_full()
                            .min_w_0()
                            .items_start()
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .debug_selector(move || format!("pdf-outline-entry-{index}"))
                            .hover(|row| row.bg(cx.theme().colors().ghost_element_hover))
                            .active(|row| row.bg(cx.theme().colors().ghost_element_active))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_outline_entry(index, window, cx);
                            }))
                            .tooltip(Tooltip::text(title))
                            .child(
                                div()
                                    .w(px(entry.depth as f32 * 16.0))
                                    // Deep trees must leave room for the title even in a narrow sidebar.
                                    .max_w(gpui::relative(0.4))
                                    .flex_none(),
                            )
                            .child(
                                h_flex()
                                    .w_4()
                                    .h_6()
                                    .mr_1()
                                    .flex_none()
                                    .debug_selector(move || format!("pdf-outline-toggle-{index}"))
                                    .when(has_children, |slot| {
                                        slot.child(
                                            Disclosure::new(
                                                ("pdf-outline-disclosure", index),
                                                expanded,
                                            )
                                            .shape(IconButtonShape::Square)
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    if !this.sidebar.collapsed.remove(&index) {
                                                        this.sidebar.collapsed.insert(index);
                                                    }
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("pdf-outline-title-{index}"))
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .child(Label::new(entry.title)),
                            )
                            .into_any_element()
                    }),
                )
                .size_full(),
            )
            .vertical_scrollbar_for(&state, window, cx)
            .into_any_element()
    }

    fn activate_outline_entry(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .sidebar
            .outline
            .as_ref()
            .and_then(|outline| outline.get(index))
        else {
            return;
        };
        if let Some(target) = entry.target.clone() {
            self.follow_link_target(target, cx);
            window.focus(&self.focus_handle, cx);
        } else {
            if !self.sidebar.collapsed.remove(&index) {
                self.sidebar.collapsed.insert(index);
            }
            cx.notify();
        }
    }

    fn thumbnail_list_state(&mut self) -> ListState {
        let page_count = self.page_count();
        let state = self.sidebar.thumbnail_scroll.get_or_insert_with(|| {
            // Reserve every page's space before scrolling; raster images
            // are still requested only for pages inside the viewport.
            ListState::new(page_count, ListAlignment::Top, px(100.0)).measure_all()
        });
        if state.item_count() != page_count {
            state.reset(page_count);
        }
        if !self.sidebar.metadata_pending
            && page_count > 0
            && let Some(mut offset) = self.sidebar.reload_thumbnail.take()
        {
            offset.item_ix = offset.item_ix.min(page_count - 1);
            state.scroll_to(offset);
        }
        state.clone()
    }

    fn render_thumbnails(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.thumbnail_list_state();
        let current_page = self.current_page(f32::from(self.scroll_handle.bounds().size.width));
        let error = self.sidebar.thumbnail_error.clone();
        // Layout can measure off-screen rows. Wait until it finishes to request
        // only the thumbnails that ended up inside the viewport.
        let viewer = cx.weak_entity();
        cx.defer(move |cx| {
            if let Some(viewer) = viewer.upgrade() {
                viewer.update(cx, |this, cx| {
                    if let Some(state) = this.sidebar.thumbnail_scroll.as_ref() {
                        let start = state.logical_scroll_top().item_ix;
                        let bottom = state.viewport_bounds().bottom();
                        let end = (start..state.item_count())
                            .take_while(|&page| {
                                state
                                    .bounds_for_item(page)
                                    .is_some_and(|bounds| bounds.top() < bottom)
                            })
                            .last()
                            .map_or(start, |page| page + 1);
                        this.sidebar.thumbnail_range = start..end;
                        this.sidebar.trim_thumbnails(cx);
                    }
                    this.request_thumbnail(cx);
                });
            }
        });
        v_flex()
            .flex_1()
            .min_h_0()
            .when_some(error, |column, error| {
                column.child(
                    v_flex()
                        .px_2()
                        .gap_1()
                        .child(Label::new(error).size(LabelSize::Small).color(Color::Error))
                        .child(
                            Button::new("pdf-retry-thumbnails", "Retry").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.sidebar.stop_thumbnails();
                                    this.sidebar.thumbnail_error = None;
                                    cx.notify();
                                },
                            )),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(
                            state.clone(),
                            cx.processor(move |this, page: usize, _, cx| {
                                let selected = page == current_page;
                                let (width, height) = this
                                    .page_dimensions()
                                    .get(page)
                                    .map(|dimensions| {
                                        let scale = thumbnail_scale(dimensions) / 2.0;
                                        (dimensions.width * scale, dimensions.height * scale)
                                    })
                                    .unwrap_or((THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
                                let preview = if let Some(image) =
                                    this.sidebar.thumbnails.get(&page).cloned()
                                {
                                    this.sidebar.touch_thumbnail(page);
                                    img(image).size_full().into_any_element()
                                } else {
                                    div()
                                        .size_full()
                                        .bg(gpui::white())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Label::new("…").color(Color::Muted))
                                        .into_any_element()
                                };
                                v_flex()
                                    .id(("pdf-thumbnail", page))
                                    .debug_selector(move || format!("pdf-thumbnail-{page}"))
                                    .w_full()
                                    .px_2()
                                    .py_2()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .gap_1()
                                    .cursor_pointer()
                                    .when(selected, |row| {
                                        row.bg(cx.theme().colors().element_selected)
                                    })
                                    .hover(|row| row.bg(cx.theme().colors().element_hover))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.scroll_to_page(page, cx);
                                        window.focus(&this.focus_handle, cx);
                                    }))
                                    .child(
                                        div()
                                            .w_full()
                                            .max_w(px(width))
                                            .flex_none()
                                            // Resolve the width limit before the aspect ratio so
                                            // the row is measured using the shrunken image height.
                                            .child(
                                                div()
                                                    .debug_selector(move || {
                                                        format!("pdf-thumbnail-image-{page}")
                                                    })
                                                    .w_full()
                                                    .aspect_ratio(width / height)
                                                    .child(preview),
                                            ),
                                    )
                                    .child(
                                        Label::new(format!("{}", page + 1)).size(LabelSize::Small),
                                    )
                                    .into_any_element()
                            }),
                        )
                        .size_full(),
                    )
                    .vertical_scrollbar_for(&state, window, cx),
            )
            .into_any_element()
    }

    fn start_thumbnail_worker(&mut self, cx: &mut Context<Self>) -> bool {
        let (requests, receiver) = smol::channel::bounded::<ThumbnailRequest>(1);
        let (sender, results) = smol::channel::bounded::<ThumbnailResult>(1);
        let bytes = self.pdf_item.read(cx).pdf_bytes().clone();
        let spawn = std::thread::Builder::new()
            .name("pdf-thumbnails".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let pdf = pdf_renderer::open_pdf(&bytes).map_err(|error| format!("{error:#}"));
                while let Ok(request) = receiver.recv_blocking() {
                    let result = match &pdf {
                        Ok(pdf) => pdf_renderer::render_single_page(
                            pdf,
                            request.page,
                            request.scale,
                            hayro::vello_cpu::color::palette::css::WHITE,
                        )
                        .map(|rendered| rendered.image)
                        .map_err(|error| format!("{error:#}")),
                        Err(error) => Err(error.clone()),
                    };
                    if sender.send_blocking((request.page, result)).is_err() {
                        break;
                    }
                }
            });
        if let Err(error) = spawn {
            log::error!("pdf_viewer: failed to start thumbnail worker: {error:#}");
            self.sidebar.thumbnail_error = Some("Could not start thumbnail rendering".into());
            cx.notify();
            return false;
        }
        self.sidebar.thumbnail_sender = Some(requests);
        self.sidebar.thumbnail_task = Some(cx.spawn(async move |this, cx| {
            while let Ok((page, result)) = results.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.sidebar.thumbnail_pending = None;
                        match result {
                            Ok(image) => this.sidebar.insert_thumbnail(page, image, cx),
                            Err(error) => {
                                log::error!("pdf_viewer: thumbnail page {}: {error}", page + 1);
                                this.sidebar.thumbnail_error = Some(
                                    format!("Could not render thumbnail for page {}", page + 1)
                                        .into(),
                                );
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        true
    }

    fn request_thumbnail(&mut self, cx: &mut Context<Self>) {
        if !self.sidebar.open
            || self.sidebar.mode != SidebarMode::Thumbnails
            || self.sidebar.thumbnail_pending.is_some()
            || self.sidebar.thumbnail_error.is_some()
            || !self.pages_in_flight.is_empty()
        {
            return;
        }
        let Some(page) = self
            .sidebar
            .thumbnail_range
            .clone()
            .find(|page| !self.sidebar.thumbnails.contains_key(page))
        else {
            return;
        };
        let Some(dimensions) = self.page_dimensions().get(page) else {
            return;
        };
        let scale = thumbnail_scale(dimensions);
        if self.sidebar.thumbnail_sender.is_none() && !self.start_thumbnail_worker(cx) {
            return;
        }
        if let Some(sender) = &self.sidebar.thumbnail_sender {
            match sender.try_send(ThumbnailRequest { page, scale }) {
                Ok(()) => self.sidebar.thumbnail_pending = Some(page),
                Err(error) => {
                    log::error!("pdf_viewer: could not request thumbnail: {error}");
                    self.sidebar.thumbnail_error = Some("Thumbnail rendering stopped".into());
                    cx.notify();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation_tests::{blank_pdf, open_viewer_on};
    use crate::pdf_renderer::LinkTarget;
    use gpui::{Modifiers, MouseButton, TestAppContext};

    fn redraw_sidebar(viewer: &gpui::Entity<PdfViewer>, cx: &mut gpui::VisualTestContext) {
        for _ in 0..2 {
            viewer.update_in(cx, |_, window, _| window.refresh());
            cx.run_until_parked();
        }
    }

    fn drag_sidebar_to(
        viewer: &gpui::Entity<PdfViewer>,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut gpui::VisualTestContext,
    ) {
        let handle = cx
            .debug_bounds("pdf-sidebar-resize-handle")
            .expect("resize handle")
            .center();
        cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            handle + gpui::point(px(5.0), px(0.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
        redraw_sidebar(viewer, cx);
    }

    fn outline_entry(depth: usize) -> PdfOutlineEntry {
        PdfOutlineEntry {
            title: format!("Section {depth}"),
            depth,
            target: None,
        }
    }

    fn thumbnail() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::new(2, 2),
        )]))
    }

    #[gpui::test]
    async fn outline_loading_does_not_block_metadata_and_reload_discards_old_results(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.page_count(), 10);
            assert!(this.sidebar.outline.is_none());
            assert!(this.sidebar.outline_task.is_none());
        });
        let (sender, receiver) = smol::channel::bounded(1);
        viewer.update_in(cx, |this, window, cx| {
            let task = cx.background_spawn(async move { Ok(receiver.recv().await?) });
            this.receive_outline(task, cx);
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.page_count(), 10);
            assert!(this.sidebar.outline.is_none());
            assert!(this.scroll_handle.bounds().size.width > px(0.0));
        });
        viewer.update(cx, |this, cx| {
            sender
                .try_send(vec![outline_entry(0)])
                .expect("complete old outline");
            this.reload_document(cx);
            this.sidebar.open = false;
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert!(this.sidebar.outline.is_none());
            assert!(this.sidebar.outline_task.is_none());
        });
        viewer.update(cx, |this, cx| {
            this.receive_outline(Task::ready(Ok(Vec::new())), cx);
        });
        cx.run_until_parked();
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.sidebar.outline, Some(Vec::new()));
        });
    }

    #[test]
    fn collapsing_an_outline_hides_only_descendants() {
        let entries = vec![
            outline_entry(0),
            outline_entry(1),
            outline_entry(2),
            outline_entry(1),
            outline_entry(0),
        ];
        assert_eq!(
            visible_outline_entries(&entries, &HashSet::new()),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(
            visible_outline_entries(&entries, &HashSet::from([1])),
            vec![0, 1, 3, 4]
        );
        assert_eq!(
            visible_outline_entries(&entries, &HashSet::from([0, 1])),
            vec![0, 4]
        );
    }

    #[gpui::test]
    fn reload_matches_unique_outline_paths_and_falls_back_to_surviving_parents(cx: &mut App) {
        let entry = |title: &str, depth| PdfOutlineEntry {
            title: title.into(),
            depth,
            target: None,
        };
        let mut sidebar = PdfSidebar {
            outline: Some(vec![
                entry("A", 0),
                entry("a", 1),
                entry("B", 0),
                entry("b", 1),
            ]),
            collapsed: HashSet::from([0]),
            visible_outline: vec![0, 2, 3],
            outline_scroll: Some(ListState::new(3, ListAlignment::Top, px(100.0))),
            ..Default::default()
        };
        sidebar
            .outline_scroll
            .as_ref()
            .expect("list")
            .scroll_to(ListOffset {
                item_ix: 2,
                offset_in_item: px(7.0),
            });
        sidebar.prepare_reload(cx);
        sidebar.prepare_reload(cx);
        let snapshot = sidebar.reload_outline.clone().expect("saved outline");
        sidebar.restore_outline(vec![
            entry("New", 0),
            entry("A", 0),
            entry("a", 1),
            entry("B", 0),
            entry("b", 1),
        ]);
        assert_eq!(sidebar.collapsed, HashSet::from([1]));
        let offset = sidebar
            .outline_scroll
            .as_ref()
            .expect("restored list")
            .logical_scroll_top();
        assert_eq!(sidebar.visible_outline.get(offset.item_ix), Some(&4));
        assert_eq!(offset.offset_in_item, px(7.0));
        sidebar.reload_outline = Some(snapshot.clone());
        sidebar.restore_outline(vec![entry("A", 0), entry("a", 1), entry("B", 0)]);
        let offset = sidebar
            .outline_scroll
            .as_ref()
            .expect("parent list")
            .logical_scroll_top();
        assert_eq!(sidebar.visible_outline.get(offset.item_ix), Some(&2));
        assert_eq!(offset.offset_in_item, px(0.0));
        sidebar.reload_outline = Some(snapshot);
        sidebar.restore_outline(vec![
            entry("A", 0),
            entry("a", 1),
            entry("A", 0),
            entry("B", 0),
        ]);
        assert!(
            sidebar.collapsed.is_empty(),
            "ambiguous paths must not be restored"
        );
    }

    #[gpui::test]
    async fn reload_restores_both_sidebar_scroll_positions_without_overwriting_later_changes(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        let entries: Vec<_> = (0..80)
            .map(|index| PdfOutlineEntry {
                title: format!("Section {index}"),
                depth: 0,
                target: None,
            })
            .collect();
        viewer.update_in(cx, |this, window, cx| {
            this.sidebar.outline = Some(entries.clone());
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        let maximum = viewer.read_with(cx, |this, _| {
            let state = this.sidebar.outline_scroll.as_ref().expect("outline list");
            let last = state
                .bounds_for_item(79)
                .expect("last row measured before scrolling");
            let maximum = state.max_offset_for_scrollbar().y;
            assert!(
                (f32::from(maximum - (last.bottom() - state.viewport_bounds().bottom()))).abs()
                    < 1.0
            );
            maximum
        });
        viewer.update(cx, |this, cx| {
            this.sidebar
                .outline_scroll
                .as_ref()
                .expect("outline list")
                .scroll_to_end();
            cx.notify();
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert_eq!(
                this.sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("outline list")
                    .max_offset_for_scrollbar()
                    .y,
                maximum
            );
        });
        viewer.update(cx, |this, cx| {
            this.sidebar
                .outline_scroll
                .as_ref()
                .expect("outline list")
                .scroll_to(ListOffset {
                    item_ix: 40,
                    offset_in_item: px(9.0),
                });
            this.thumbnail_list_state().scroll_to(ListOffset {
                item_ix: 4,
                offset_in_item: px(9.0),
            });
            this.reload_document(cx);
            this.reload_document(cx);
            this.sidebar.outline_task =
                Some(cx.spawn(async |_, _| std::future::pending::<()>().await));
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            this.receive_outline(Task::ready(Ok(entries.clone())), cx)
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            let offset = this
                .sidebar
                .outline_scroll
                .as_ref()
                .expect("restored outline")
                .logical_scroll_top();
            assert_eq!(offset.item_ix, 40);
            assert_eq!(offset.offset_in_item, px(9.0));
            assert_eq!(
                this.sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("restored outline")
                    .max_offset_for_scrollbar()
                    .y,
                maximum
            );
            this.set_sidebar_mode(SidebarMode::Thumbnails, cx);
            this.sidebar.thumbnail_pending = Some(0);
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            let offset = this.thumbnail_list_state().logical_scroll_top();
            assert_eq!(offset.item_ix, 4);
            assert_eq!(offset.offset_in_item, px(9.0));
            this.reload_document(cx);
            this.sidebar.outline_task =
                Some(cx.spawn(async |_, _| std::future::pending::<()>().await));
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            this.thumbnail_list_state().scroll_to(ListOffset {
                item_ix: 2,
                offset_in_item: px(0.0),
            });
            this.receive_outline(Task::ready(Ok(entries)), cx);
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert!(this.sidebar.mode == SidebarMode::Thumbnails);
            assert_eq!(
                this.sidebar
                    .thumbnail_scroll
                    .as_ref()
                    .expect("thumbnail list")
                    .logical_scroll_top()
                    .item_ix,
                2
            );
        });
        viewer.update(cx, |this, _| {
            this.sidebar.reload_thumbnail = Some(ListOffset {
                item_ix: 90,
                offset_in_item: px(0.0),
            });
            assert_eq!(this.thumbnail_list_state().logical_scroll_top().item_ix, 9);
        });
    }

    #[gpui::test]
    async fn empty_outline_switches_to_thumbnails_and_disables_outline_navigation(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.receive_outline(Task::ready(Ok(Vec::new())), cx);
            this.toggle_sidebar(&ToggleSidebar, window, cx);
            this.sidebar.thumbnail_pending = Some(0);
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert!(this.sidebar.mode == SidebarMode::Thumbnails);
            assert_eq!(this.sidebar.outline, Some(Vec::new()));
        });
        let button = cx
            .debug_bounds("ICON-ListTree")
            .expect("outline button")
            .center();
        cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            this.set_sidebar_mode(SidebarMode::Outline, cx);
            assert!(this.sidebar.mode == SidebarMode::Thumbnails);
        });
        assert!(cx.debug_bounds("pdf-thumbnail-0").is_some());
        assert!(cx.debug_bounds("pdf-collapse-outline").is_none());
    }

    #[gpui::test]
    async fn temporary_empty_outlines_preserve_state_and_respect_explicit_thumbnail_choices(
        cx: &mut TestAppContext,
    ) {
        for choice in ["automatic", "before", "during"] {
            let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
            let entries: Vec<_> = (0..40)
                .flat_map(|index| {
                    [
                        PdfOutlineEntry {
                            title: format!("Chapter {index}"),
                            depth: 0,
                            target: None,
                        },
                        PdfOutlineEntry {
                            title: "Section".into(),
                            depth: 1,
                            target: None,
                        },
                    ]
                })
                .collect();
            viewer.update_in(cx, |this, window, cx| {
                this.sidebar.outline = Some(entries.clone());
                this.sidebar.collapsed.insert(0);
                this.toggle_sidebar(&ToggleSidebar, window, cx);
            });
            redraw_sidebar(&viewer, cx);
            viewer.update(cx, |this, cx| {
                this.sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("outline list")
                    .scroll_to(ListOffset {
                        item_ix: 40,
                        offset_in_item: px(7.0),
                    });
                if choice == "before" {
                    this.set_sidebar_mode(SidebarMode::Thumbnails, cx);
                }
                cx.notify();
            });
            redraw_sidebar(&viewer, cx);
            for _ in 0..2 {
                viewer.update(cx, |this, cx| {
                    this.sidebar.prepare_reload(cx);
                    this.sidebar.metadata_pending = false;
                    this.receive_outline(Task::ready(Ok(Vec::new())), cx);
                    this.sidebar.thumbnail_pending = Some(0);
                });
                redraw_sidebar(&viewer, cx);
                viewer.read_with(cx, |this, _| {
                    assert!(this.sidebar.mode == SidebarMode::Thumbnails);
                    assert!(this.sidebar.reload_outline.is_some());
                    assert_eq!(this.sidebar.outline_fallback, choice != "before");
                });
            }
            if choice == "during" {
                let button = cx
                    .debug_bounds("ICON-Image")
                    .expect("thumbnail button")
                    .center();
                cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
                cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
            }
            viewer.update(cx, |this, cx| {
                this.sidebar.prepare_reload(cx);
                this.sidebar.metadata_pending = false;
                this.receive_outline(Task::ready(Ok(entries)), cx);
            });
            redraw_sidebar(&viewer, cx);
            viewer.read_with(cx, |this, _| {
                let expected = if choice == "automatic" {
                    SidebarMode::Outline
                } else {
                    SidebarMode::Thumbnails
                };
                assert!(
                    this.sidebar.mode == expected,
                    "unexpected mode for {choice}"
                );
                assert!(!this.sidebar.outline_fallback);
                assert!(this.sidebar.reload_outline.is_none());
                assert_eq!(this.sidebar.collapsed, HashSet::from([0]));
                let offset = this
                    .sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("restored outline")
                    .logical_scroll_top();
                assert_eq!(offset.item_ix, 40);
                assert_eq!(offset.offset_in_item, px(7.0));
            });
        }
    }

    #[gpui::test]
    async fn outline_completion_preserves_the_selected_mode_and_errors_do_not_mean_empty(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        let (sender, receiver) = smol::channel::bounded(1);
        viewer.update_in(cx, |this, window, cx| {
            let task = cx.background_spawn(async move { Ok(receiver.recv().await?) });
            this.receive_outline(task, cx);
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            assert!(this.sidebar.mode == SidebarMode::Outline);
            assert!(this.sidebar.outline.is_none());
            this.set_sidebar_mode(SidebarMode::Thumbnails, cx);
            this.sidebar.thumbnail_pending = Some(0);
        });
        sender
            .try_send(vec![outline_entry(0)])
            .expect("complete outline");
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            assert!(this.sidebar.mode == SidebarMode::Thumbnails);
            this.set_sidebar_mode(SidebarMode::Outline, cx);
            assert!(this.sidebar.mode == SidebarMode::Outline);
            this.sidebar.clear_document(cx);
            this.receive_outline(
                Task::ready(Err(anyhow::anyhow!("outline parse failed"))),
                cx,
            );
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert!(this.sidebar.mode == SidebarMode::Outline);
            assert!(this.sidebar.outline.is_none());
            assert!(this.sidebar.outline_error.is_some());
        });
    }

    #[test]
    fn thumbnail_resolution_is_bounded_for_portrait_and_landscape() {
        for (width, height) in [(612.0, 792.0), (1200.0, 300.0), (300.0, 3000.0)] {
            let dimensions = PageDimensions { width, height };
            let scale = thumbnail_scale(&dimensions);
            assert!(width * scale <= THUMBNAIL_WIDTH * 2.0 + 0.01);
            assert!(height * scale <= THUMBNAIL_HEIGHT * 2.0 + 0.01);
        }
    }

    #[gpui::test]
    async fn thumbnail_placeholders_reserve_the_entire_document_before_scrolling(
        cx: &mut TestAppContext,
    ) {
        let count = 80;
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(count), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            for (page, dimensions) in this
                .metadata
                .as_mut()
                .expect("metadata")
                .page_dimensions
                .iter_mut()
                .enumerate()
            {
                if page % 2 == 1 {
                    *dimensions = PageDimensions {
                        width: 792.0,
                        height: 612.0,
                    };
                }
            }
            this.toggle_sidebar(&ToggleSidebar, window, cx);
            this.set_sidebar_mode(SidebarMode::Thumbnails, cx);
            this.sidebar.thumbnail_pending = Some(0);
        });
        redraw_sidebar(&viewer, cx);
        for width in [224.0, MIN_SIDEBAR_WIDTH] {
            viewer.update(cx, |this, cx| {
                this.sidebar.width = Some(px(width));
                this.thumbnail_list_state().scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.0),
                });
                cx.notify();
            });
            redraw_sidebar(&viewer, cx);
            let maximum = viewer.read_with(cx, |this, _| {
                let state = this
                    .sidebar
                    .thumbnail_scroll
                    .as_ref()
                    .expect("thumbnail list");
                let last = state
                    .bounds_for_item(count - 1)
                    .expect("last placeholder measured before scrolling");
                let viewport = state.viewport_bounds();
                let maximum = state.max_offset_for_scrollbar().y;
                assert!((f32::from(maximum - (last.bottom() - viewport.bottom()))).abs() < 1.0);
                assert!(this.sidebar.thumbnail_range.end < count);
                maximum
            });
            viewer.update(cx, |this, cx| {
                this.sidebar.insert_thumbnail(0, thumbnail(), cx);
                this.thumbnail_list_state().scroll_to_end();
                cx.notify();
            });
            redraw_sidebar(&viewer, cx);
            viewer.read_with(cx, |this, _| {
                let state = this
                    .sidebar
                    .thumbnail_scroll
                    .as_ref()
                    .expect("thumbnail list");
                assert_eq!(state.max_offset_for_scrollbar().y, maximum);
                assert!(this.sidebar.thumbnail_range.contains(&(count - 1)));
            });
        }
    }

    #[gpui::test]
    async fn outline_expansion_preserves_the_visible_entry_and_offset(cx: &mut TestAppContext) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.sidebar.outline = Some(
                (0..40)
                    .flat_map(|_| [outline_entry(0), outline_entry(1)])
                    .collect(),
            );
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| {
            this.sidebar
                .outline_scroll
                .as_ref()
                .expect("outline list")
                .scroll_to(ListOffset {
                    item_ix: 40,
                    offset_in_item: px(9.0),
                });
            cx.notify();
        });
        redraw_sidebar(&viewer, cx);
        for _ in 0..2 {
            let button = cx
                .debug_bounds("pdf-outline-toggle-40")
                .expect("visible disclosure")
                .center();
            cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
            redraw_sidebar(&viewer, cx);
            viewer.read_with(cx, |this, _| {
                let offset = this
                    .sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("outline list")
                    .logical_scroll_top();
                assert_eq!(offset.item_ix, 40);
                assert_eq!(offset.offset_in_item, px(9.0));
            });
        }
        viewer.update_in(cx, |this, window, cx| {
            this.activate_outline_entry(38, window, cx)
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            let offset = this
                .sidebar
                .outline_scroll
                .as_ref()
                .expect("outline list")
                .logical_scroll_top();
            assert_eq!(offset.item_ix, 39);
            assert_eq!(this.sidebar.visible_outline.get(offset.item_ix), Some(&40));
            assert_eq!(offset.offset_in_item, px(9.0));
        });
    }

    #[gpui::test]
    async fn thumbnail_requests_settle_when_the_viewport_exceeds_the_cache_limit(
        cx: &mut TestAppContext,
    ) {
        let count = THUMBNAIL_CACHE_LIMIT + 1;
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(count), cx).await;
        viewer.update(cx, |this, cx| {
            let (sender, receiver) = smol::channel::bounded(1);
            this.sidebar.open = true;
            this.sidebar.mode = SidebarMode::Thumbnails;
            this.sidebar.thumbnail_range = 0..count;
            this.sidebar.thumbnail_sender = Some(sender);
            this.pages_in_flight.clear();
            let mut requests = 0;
            for _ in 0..count * 2 {
                this.request_thumbnail(cx);
                match receiver.try_recv() {
                    Ok(request) => {
                        requests += 1;
                        this.sidebar.insert_thumbnail(request.page, thumbnail(), cx);
                        this.sidebar.thumbnail_pending = None;
                    }
                    Err(smol::channel::TryRecvError::Empty) => break,
                    Err(error) => panic!("thumbnail queue unexpectedly closed: {error}"),
                }
            }
            assert_eq!(requests, count);
            assert!((0..count).all(|page| this.sidebar.thumbnails.contains_key(&page)));
            this.sidebar.thumbnail_range = 1..count;
            this.sidebar.trim_thumbnails(cx);
            assert_eq!(this.sidebar.thumbnails.len(), THUMBNAIL_CACHE_LIMIT);
            assert!(!this.sidebar.thumbnails.contains_key(&0));
            assert!((1..count).all(|page| this.sidebar.thumbnails.contains_key(&page)));
        });
    }

    #[gpui::test]
    fn thumbnail_cache_evicts_least_recently_used_images_and_splits_do_not_share_them(
        cx: &mut App,
    ) {
        let mut sidebar = PdfSidebar::default();
        for page in 0..THUMBNAIL_CACHE_LIMIT {
            sidebar.insert_thumbnail(page, thumbnail(), cx);
        }
        sidebar.touch_thumbnail(0);
        sidebar.insert_thumbnail(THUMBNAIL_CACHE_LIMIT, thumbnail(), cx);
        assert_eq!(sidebar.thumbnails.len(), THUMBNAIL_CACHE_LIMIT);
        assert!(sidebar.thumbnails.contains_key(&0));
        assert!(!sidebar.thumbnails.contains_key(&1));
        sidebar.open = true;
        sidebar.mode = SidebarMode::Thumbnails;
        let split = sidebar.clone_for_split();
        assert!(split.open);
        assert!(split.mode == SidebarMode::Thumbnails);
        assert!(split.thumbnails.is_empty());
        assert!(split.thumbnail_sender.is_none());
        sidebar.clear_document(cx);
        assert!(sidebar.thumbnails.is_empty());
        assert!(sidebar.thumbnail_order.is_empty());
    }

    #[gpui::test]
    async fn sidebar_toggle_changes_document_width_and_preserves_the_reading_position(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update(cx, |this, cx| this.scroll_to_page_point(4, 100.0, cx));
        cx.run_until_parked();
        let (width, position) = viewer.read_with(cx, |this, _| {
            let width = f32::from(this.scroll_handle.bounds().size.width);
            (
                width,
                this.reading_position(PdfViewer::page_fit_width(width)),
            )
        });
        let button = cx
            .debug_bounds("pdf-toggle-sidebar")
            .expect("PDF toolbar button")
            .center();
        cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
        for _ in 0..2 {
            viewer.update_in(cx, |_, window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("pdf-navigation-sidebar").is_some());
        viewer.read_with(cx, |this, _| {
            let sidebar_width = f32::from(this.scroll_handle.bounds().size.width);
            assert!(sidebar_width < width);
            let after = this.reading_position(PdfViewer::page_fit_width(sidebar_width));
            let (before_page, before_point) = position.expect("reading position");
            let (after_page, after_point) = after.expect("reading position after opening sidebar");
            assert_eq!(before_page, after_page);
            assert!(
                (before_point - after_point).abs() < 1.0,
                "reading position changed from {before_point} to {after_point}"
            );
        });
        viewer.update_in(cx, |this, window, cx| {
            this.toggle_sidebar(&ToggleSidebar, window, cx)
        });
        for _ in 0..2 {
            viewer.update_in(cx, |_, window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("pdf-navigation-sidebar").is_none());
        viewer.read_with(cx, |this, _| {
            assert_eq!(f32::from(this.scroll_handle.bounds().size.width), width)
        });
    }

    #[gpui::test]
    async fn thumbnail_requests_wait_for_the_document_and_stop_when_hidden(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            let (sender, receiver) = smol::channel::bounded(1);
            this.sidebar.open = true;
            this.sidebar.mode = SidebarMode::Thumbnails;
            this.sidebar.thumbnail_sender = Some(sender);
            this.sidebar.thumbnail_range = 5..8;
            this.pages_in_flight.insert(0);
            this.request_thumbnail(cx);
            assert!(receiver.try_recv().is_err());
            this.pages_in_flight.clear();
            this.request_thumbnail(cx);
            let request = receiver.try_recv().expect("visible thumbnail requested");
            assert_eq!(request.page, 5);
            this.request_thumbnail(cx);
            assert!(
                receiver.try_recv().is_err(),
                "only one thumbnail may be in flight"
            );
            this.toggle_sidebar(&ToggleSidebar, window, cx);
            assert!(this.sidebar.thumbnail_sender.is_none());
            assert!(this.sidebar.thumbnail_pending.is_none());
            this.request_thumbnail(cx);
            assert!(receiver.try_recv().is_err());
        });
    }

    #[gpui::test]
    async fn clicking_a_thumbnail_navigates_to_the_page(cx: &mut TestAppContext) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.toggle_sidebar(&ToggleSidebar, window, cx);
            this.set_sidebar_mode(SidebarMode::Thumbnails, cx);
            for page in 0..10 {
                this.sidebar.insert_thumbnail(page, thumbnail(), cx);
            }
            this.thumbnail_list_state().scroll_to(ListOffset {
                item_ix: 4,
                offset_in_item: px(0.0),
            });
        });
        cx.run_until_parked();
        let position = cx
            .debug_bounds("pdf-thumbnail-4")
            .expect("thumbnail in view")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        viewer.read_with(cx, |this, _| {
            let width = f32::from(this.scroll_handle.bounds().size.width);
            assert_eq!(this.current_page(width), 4);
        });
    }

    #[gpui::test]
    async fn thumbnails_and_placeholders_shrink_to_fit_a_narrow_sidebar(cx: &mut TestAppContext) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            *this
                .metadata
                .as_mut()
                .expect("metadata")
                .page_dimensions
                .get_mut(1)
                .expect("second page") = PageDimensions {
                width: 792.0,
                height: 612.0,
            };
            this.toggle_sidebar(&ToggleSidebar, window, cx);
            this.set_sidebar_mode(SidebarMode::Thumbnails, cx);
            this.sidebar.insert_thumbnail(0, thumbnail(), cx);
            this.sidebar.thumbnail_pending = Some(1);
        });
        redraw_sidebar(&viewer, cx);
        let sidebar = cx.debug_bounds("pdf-navigation-sidebar").expect("sidebar");
        let mut surrounding_height: Option<f32> = None;
        for width in [224.0, 130.0, MIN_SIDEBAR_WIDTH, 224.0] {
            drag_sidebar_to(
                &viewer,
                gpui::point(sidebar.left() + px(width), sidebar.center().y),
                cx,
            );
            for (page, (selector, row_selector)) in [
                ("pdf-thumbnail-image-0", "pdf-thumbnail-0"),
                ("pdf-thumbnail-image-1", "pdf-thumbnail-1"),
            ]
            .into_iter()
            .enumerate()
            {
                let preview = cx
                    .debug_bounds(selector)
                    .expect("visible thumbnail preview");
                let row = cx
                    .debug_bounds(row_selector)
                    .expect("visible thumbnail row");
                let sidebar = cx.debug_bounds("pdf-navigation-sidebar").expect("sidebar");
                assert!(preview.left() >= sidebar.left() + px(7.0));
                assert!(preview.right() <= sidebar.right() - px(7.0));
                let extra_height = f32::from(row.size.height - preview.size.height);
                assert!(extra_height < 50.0, "excessive thumbnail spacing: {row:?}");
                if let Some(expected) = surrounding_height {
                    assert!(
                        (extra_height - expected).abs() < 1.0,
                        "thumbnail spacing must stay constant when resizing"
                    );
                } else {
                    surrounding_height = Some(extra_height);
                }
                assert!((f32::from(preview.top() - row.top()) - 8.0).abs() < 1.0);
                let dimensions = viewer.read_with(cx, |this, _| {
                    *this.page_dimensions().get(page).expect("page dimensions")
                });
                let expected_width = (dimensions.width * thumbnail_scale(&dimensions) / 2.0)
                    .min(f32::from(sidebar.size.width) - 17.0);
                assert!(
                    (f32::from(preview.size.width) - expected_width).abs() < 1.0,
                    "incorrect thumbnail width for sidebar {width}: {preview:?}"
                );
                assert!(
                    (f32::from(preview.size.width) / f32::from(preview.size.height)
                        - dimensions.width / dimensions.height)
                        .abs()
                        < 0.01,
                    "thumbnail aspect ratio changed: {preview:?}"
                );
            }
            let first = cx.debug_bounds("pdf-thumbnail-0").expect("first thumbnail");
            let second = cx
                .debug_bounds("pdf-thumbnail-1")
                .expect("second thumbnail");
            assert!((f32::from(second.top() - first.bottom())).abs() < 1.0);
            viewer.read_with(cx, |this, _| {
                let state = this
                    .sidebar
                    .thumbnail_scroll
                    .as_ref()
                    .expect("thumbnail list");
                let viewport = state.viewport_bounds();
                let range = this.sidebar.thumbnail_range.clone();
                assert_eq!(range.start, 0);
                assert!(range.contains(&1));
                for page in range.clone() {
                    let row = state.bounds_for_item(page).expect("visible row bounds");
                    assert!(row.top() < viewport.bottom());
                }
                if let Some(next) = state.bounds_for_item(range.end) {
                    assert!(next.top() >= viewport.bottom());
                }
            });
        }
        viewer.update(cx, |this, cx| {
            this.thumbnail_list_state().scroll_to(ListOffset {
                item_ix: 4,
                offset_in_item: px(0.0),
            });
            cx.notify();
        });
        redraw_sidebar(&viewer, cx);
        drag_sidebar_to(
            &viewer,
            gpui::point(sidebar.left() + px(130.0), sidebar.center().y),
            cx,
        );
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.sidebar.thumbnail_range.start, 4);
            let state = this
                .sidebar
                .thumbnail_scroll
                .as_ref()
                .expect("thumbnail list");
            let row = state.bounds_for_item(4).expect("scrolled thumbnail");
            assert!((f32::from(row.top() - state.viewport_bounds().top())).abs() < 1.0);
        });
        let (sender, receiver) = smol::channel::bounded(1);
        viewer.update(cx, |this, cx| {
            this.sidebar.thumbnail_pending = None;
            this.sidebar.thumbnail_sender = Some(sender);
            this.pages_in_flight.clear();
            this.request_thumbnail(cx);
        });
        assert_eq!(
            receiver.try_recv().expect("visible thumbnail request").page,
            4
        );
    }

    #[gpui::test]
    async fn collapse_all_closes_nested_outline_groups_without_navigating(cx: &mut TestAppContext) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.sidebar.outline = Some([0, 1, 2, 0, 1].into_iter().map(outline_entry).collect());
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        for width in [MIN_SIDEBAR_WIDTH, 224.0, 420.0] {
            viewer.update(cx, |this, cx| {
                this.sidebar.width = Some(px(width));
                cx.notify();
            });
            redraw_sidebar(&viewer, cx);
            let button = cx
                .debug_bounds("pdf-collapse-outline")
                .expect("collapse all button");
            let sidebar = cx.debug_bounds("pdf-navigation-sidebar").expect("sidebar");
            assert!(
                button.right() <= sidebar.right()
                    && button.left() >= sidebar.center().x - button.size.width / 2.0
                    && sidebar.right() - button.right() < button.size.width,
                "collapse all must stay at the right edge at width {width}: {button:?}"
            );
        }
        let button = cx
            .debug_bounds("pdf-collapse-outline")
            .expect("collapse all button");
        let sidebar = cx.debug_bounds("pdf-navigation-sidebar").expect("sidebar");
        assert!(button.right() <= sidebar.right());
        cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.sidebar.collapsed, HashSet::from([0, 1, 3]));
            assert_eq!(this.sidebar.visible_outline, vec![0, 3]);
            assert_eq!(
                this.current_page(f32::from(this.scroll_handle.bounds().size.width)),
                0
            );
        });
        viewer.update_in(cx, |this, window, cx| {
            this.activate_outline_entry(0, window, cx)
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.sidebar.visible_outline, vec![0, 1, 3]);
        });
        viewer.update(cx, |this, cx| {
            this.sidebar.outline = Some((0..80).map(|index| outline_entry(index % 2)).collect());
            this.sidebar.collapsed.clear();
            cx.notify();
        });
        redraw_sidebar(&viewer, cx);
        let tracked_state = viewer.read_with(cx, |this, _| {
            this.sidebar.outline_scroll.clone().expect("outline list")
        });
        let expanded_maximum = tracked_state.max_offset_for_scrollbar().y;
        assert!(expanded_maximum > px(0.0));
        let button = cx
            .debug_bounds("pdf-collapse-outline")
            .expect("collapse all button");
        cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
        redraw_sidebar(&viewer, cx);
        assert_eq!(
            tracked_state.item_count(),
            40,
            "the handle retained by the scrollbar must reflect collapsed rows"
        );
        assert!(tracked_state.max_offset_for_scrollbar().y < expanded_maximum);
        viewer.update(cx, |_, cx| {
            tracked_state.scroll_to_end();
            cx.notify();
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert_eq!(
                this.sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("outline list")
                    .logical_scroll_top(),
                tracked_state.logical_scroll_top()
            );
        });
        viewer.update(cx, |this, cx| {
            this.set_sidebar_mode(SidebarMode::Thumbnails, cx)
        });
        redraw_sidebar(&viewer, cx);
        assert!(cx.debug_bounds("pdf-collapse-outline").is_none());
    }

    #[gpui::test]
    async fn outline_titles_wrap_and_reflow_without_exceeding_the_sidebar(cx: &mut TestAppContext) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.sidebar.outline = Some([
                "This is a long outline title that should wrap across several lines instead of being cut off at the right edge of the PDF sidebar.".to_string(),
                "空白を含まない日本語の長い見出しも幅に応じて折り返されます".repeat(2),
                "AnExtremelyLongUnbrokenOutlineTitleWithoutAnyWhitespace".repeat(2),
            ].into_iter().zip([0, 1, 12]).map(|(title, depth)| PdfOutlineEntry { title, depth, target: None }).collect());
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        let first = cx
            .debug_bounds("pdf-outline-entry-0")
            .expect("first outline entry");
        let second = cx
            .debug_bounds("pdf-outline-entry-1")
            .expect("second outline entry");
        let third = cx
            .debug_bounds("pdf-outline-entry-2")
            .expect("unbroken outline entry");
        assert!(
            first.size.height > px(28.0),
            "a long title must occupy multiple lines: {first:?}"
        );
        assert!(
            second.size.height > px(28.0),
            "Japanese titles must wrap without spaces: {second:?}"
        );
        assert!(
            third.size.height > px(28.0),
            "long words must also wrap: {third:?}"
        );
        assert!(
            second.top() >= first.bottom() - px(1.0),
            "wrapped entries must not overlap"
        );
        for width in [180.0, 224.0, 420.0] {
            viewer.update_in(cx, |this, window, cx| {
                this.sidebar.width = Some(px(width));
                this.notify_sidebar_layout_changed(window, cx);
            });
            redraw_sidebar(&viewer, cx);
            let viewport = viewer.read_with(cx, |this, _| {
                this.sidebar
                    .outline_scroll
                    .as_ref()
                    .expect("outline list")
                    .viewport_bounds()
            });
            let mut previous_bottom = viewport.top();
            for (row_selector, title_selector) in [
                ("pdf-outline-entry-0", "pdf-outline-title-0"),
                ("pdf-outline-entry-1", "pdf-outline-title-1"),
                ("pdf-outline-entry-2", "pdf-outline-title-2"),
            ] {
                let row = cx.debug_bounds(row_selector).expect("outline row");
                let title = cx.debug_bounds(title_selector).expect("outline title");
                assert!(
                    title.left() >= viewport.left() && title.right() <= viewport.right(),
                    "title must stay inside the sidebar at width {width}"
                );
                assert!(
                    row.top() >= previous_bottom - px(1.0),
                    "wrapped rows must not overlap"
                );
                previous_bottom = row.bottom();
            }
        }
        viewer.update_in(cx, |this, window, cx| {
            this.sidebar.width = Some(px(SIDEBAR_WIDTH));
            this.notify_sidebar_layout_changed(window, cx);
        });
        redraw_sidebar(&viewer, cx);
        let handle = cx
            .debug_bounds("pdf-sidebar-resize-handle")
            .expect("resize handle")
            .center();
        drag_sidebar_to(&viewer, handle + gpui::point(px(220.0), px(0.0)), cx);
        let wider = cx
            .debug_bounds("pdf-outline-entry-0")
            .expect("resized outline entry");
        assert!(wider.size.width > first.size.width);
        assert!(
            wider.size.height < first.size.height,
            "a wider sidebar must reflow the title: {first:?} -> {wider:?}"
        );
    }

    #[gpui::test]
    async fn clicking_the_outline_disclosure_does_not_navigate_to_its_target(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.sidebar.outline = Some(vec![
                PdfOutlineEntry {
                    title: "Section".into(),
                    depth: 0,
                    target: Some(LinkTarget::Page {
                        index: 6,
                        top: Some(72.0),
                    }),
                },
                PdfOutlineEntry {
                    title: "Subsection".into(),
                    depth: 1,
                    target: None,
                },
            ]);
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        let toggle = cx
            .debug_bounds("pdf-outline-toggle-0")
            .expect("disclosure")
            .center();
        cx.simulate_mouse_down(toggle, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(toggle, MouseButton::Left, Modifiers::none());
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert!(this.sidebar.collapsed.contains(&0));
            assert_eq!(
                this.current_page(f32::from(this.scroll_handle.bounds().size.width)),
                0
            );
        });
        let title = cx
            .debug_bounds("pdf-outline-title-0")
            .expect("section title")
            .center();
        cx.simulate_mouse_down(title, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(title, MouseButton::Left, Modifiers::none());
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            let width = f32::from(this.scroll_handle.bounds().size.width);
            let (page, offset) = this
                .reading_position(PdfViewer::page_fit_width(width))
                .expect("destination in view");
            assert_eq!(page, 6);
            assert!((offset - 72.0).abs() < 1.0);
        });
    }

    #[gpui::test]
    async fn dragging_the_sidebar_clamps_its_width_and_preserves_the_reading_position(
        cx: &mut TestAppContext,
    ) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update_in(cx, |this, window, cx| {
            this.toggle_sidebar(&ToggleSidebar, window, cx);
        });
        redraw_sidebar(&viewer, cx);
        viewer.update(cx, |this, cx| this.scroll_to_page_point(4, 100.0, cx));
        redraw_sidebar(&viewer, cx);
        let sidebar = cx.debug_bounds("pdf-navigation-sidebar").expect("sidebar");
        let document_width = viewer.read_with(cx, |this, _| this.scroll_handle.bounds().size.width);
        let available_width = f32::from(sidebar.size.width + document_width);
        let middle = sidebar.center().y;
        for (requested, expected) in [
            (340.0, 340.0),
            (20.0, MIN_SIDEBAR_WIDTH),
            (available_width - 10.0, available_width * MAX_SIDEBAR_RATIO),
        ] {
            drag_sidebar_to(
                &viewer,
                gpui::point(sidebar.left() + px(requested), middle),
                cx,
            );
            let actual = cx
                .debug_bounds("pdf-navigation-sidebar")
                .expect("resized sidebar");
            assert!(
                (f32::from(actual.size.width) - expected).abs() < 2.0,
                "requested {requested}, expected {expected}, actual {actual:?}"
            );
            viewer.read_with(cx, |this, _| {
                let width = f32::from(this.scroll_handle.bounds().size.width);
                let (page, offset) = this
                    .reading_position(PdfViewer::page_fit_width(width))
                    .expect("reading position");
                assert_eq!(page, 4);
                assert!(
                    (offset - 100.0).abs() < 1.0,
                    "dragging moved the reading position to {offset}"
                );
            });
        }
        let width = viewer.read_with(cx, |this, _| this.sidebar.width);
        viewer.update_in(cx, |this, window, cx| {
            this.toggle_sidebar(&ToggleSidebar, window, cx)
        });
        redraw_sidebar(&viewer, cx);
        viewer.update_in(cx, |this, window, cx| {
            this.toggle_sidebar(&ToggleSidebar, window, cx)
        });
        redraw_sidebar(&viewer, cx);
        viewer.read_with(cx, |this, _| {
            assert_eq!(this.sidebar.width, width);
            assert_eq!(this.sidebar.clone_for_split().width, width);
        });
    }

    #[gpui::test]
    async fn document_reload_clears_thumbnails_and_outline_expansion(cx: &mut TestAppContext) {
        let (viewer, cx, _directory) = open_viewer_on(blank_pdf(10), cx).await;
        viewer.update(cx, |this, cx| {
            this.sidebar.insert_thumbnail(0, thumbnail(), cx);
            this.sidebar.collapsed.insert(2);
            this.sidebar.thumbnail_pending = Some(3);
            this.sidebar.thumbnail_error = Some("Previous document".into());
            this.reload_document(cx);
            assert!(this.sidebar.thumbnails.is_empty());
            assert!(this.sidebar.collapsed.is_empty());
            assert!(this.sidebar.thumbnail_pending.is_none());
            assert!(this.sidebar.thumbnail_error.is_none());
        });
    }
}
