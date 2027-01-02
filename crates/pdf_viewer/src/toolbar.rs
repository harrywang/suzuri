use gpui::{Context, EventEmitter, IntoElement, Subscription, WeakEntity, Window};
use ui::prelude::*;
use ui::{IconButton, IconName, IconSize, Tooltip};
use workspace::{ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView, item::ItemHandle};

use super::{
    CopyDocumentText, FitToView, GoToPage, PdfViewer, ResetZoom, ToggleSidebar, ZoomIn, ZoomOut,
};

#[derive(Default)]
pub struct PdfSidebarToolbarButton {
    pdf_view: Option<WeakEntity<PdfViewer>>,
    subscription: Option<Subscription>,
}

impl PdfSidebarToolbarButton {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Render for PdfSidebarToolbarButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(pdf_view) = self.pdf_view.as_ref().and_then(WeakEntity::upgrade) else {
            return div().into_any_element();
        };
        let open = pdf_view.read(cx).sidebar.open;
        let pdf_view = pdf_view.downgrade();
        h_flex()
            .h_8()
            .pr_1()
            .debug_selector(|| "pdf-toggle-sidebar".into())
            .child(
                IconButton::new("pdf-toggle-sidebar", IconName::Menu)
                    .icon_size(IconSize::Small)
                    .aria_label("Toggle PDF sidebar")
                    .toggle_state(open)
                    .tooltip(|_, cx| Tooltip::for_action("Toggle PDF Sidebar", &ToggleSidebar, cx))
                    .on_click(move |_, window, cx| {
                        if let Some(pdf_view) = pdf_view.upgrade() {
                            pdf_view.update(cx, |this, cx| {
                                this.toggle_sidebar(&ToggleSidebar, window, cx)
                            });
                        }
                    }),
            )
            .into_any_element()
    }
}

impl EventEmitter<ToolbarItemEvent> for PdfSidebarToolbarButton {}

impl ToolbarItemView for PdfSidebarToolbarButton {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.pdf_view = None;
        self.subscription = None;
        if let Some(item) = active_pane_item.and_then(|item| item.downcast::<PdfViewer>()) {
            self.subscription = Some(cx.observe(&item, |_, _, cx| cx.notify()));
            self.pdf_view = Some(item.downgrade());
            cx.notify();
            ToolbarItemLocation::PrimaryLeft
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

pub struct PdfViewToolbarControls {
    pdf_view: Option<WeakEntity<PdfViewer>>,
    _subscription: Option<Subscription>,
}

impl PdfViewToolbarControls {
    pub fn new() -> Self {
        Self {
            pdf_view: None,
            _subscription: None,
        }
    }
}

impl Render for PdfViewToolbarControls {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(pdf_view) = self.pdf_view.as_ref().and_then(|v| v.upgrade()) else {
            return div().into_any_element();
        };

        let zoom_level = pdf_view.read(cx).zoom_level;
        let zoom_percentage = format!("{}%", (zoom_level * 100.0).round() as i32);
        let page_count = pdf_view.read(cx).page_count();
        let page_digits = page_count.max(1).to_string().len() as f32;
        let page_box_width = px(page_digits * 9.0 + 30.0);

        h_flex()
            .gap_1()
            .when(page_count > 0, |row| {
                let page_input = pdf_view.read(cx).page_input.clone();

                row.child(Label::new("Page").size(LabelSize::Small))
                    .child(
                        div()
                            .id("pdf-page-input")
                            // Enter, Escape, and GoToPage reach the box as
                            // actions. Listening here rather than on the
                            // viewer root keeps them from firing while the
                            // pages have focus.
                            .on_action({
                                let pdf_view = pdf_view.downgrade();
                                move |action: &GoToPage, window, cx| {
                                    if let Some(view) = pdf_view.upgrade() {
                                        view.update(cx, |this, cx| {
                                            this.go_to_page(action, window, cx);
                                        });
                                    }
                                }
                            })
                            .on_action({
                                let pdf_view = pdf_view.downgrade();
                                move |action: &menu::Confirm, window, cx| {
                                    if let Some(view) = pdf_view.upgrade() {
                                        view.update(cx, |this, cx| {
                                            this.confirm_page(action, window, cx);
                                        });
                                    }
                                }
                            })
                            .on_action({
                                let pdf_view = pdf_view.downgrade();
                                move |action: &menu::Cancel, window, cx| {
                                    if let Some(view) = pdf_view.upgrade() {
                                        view.update(cx, |this, cx| {
                                            this.cancel_page(action, window, cx);
                                        });
                                    }
                                }
                            })
                            .w(page_box_width)
                            .px_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(cx.theme().colors().border)
                            .bg(cx.theme().colors().editor_background)
                            .text_ui_sm(cx)
                            .child(page_input),
                    )
                    .child(Label::new(format!("of {page_count}")).size(LabelSize::Small))
            })
            .child(
                IconButton::new("zoom-out", IconName::Dash)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Zoom Out", &ZoomOut, cx))
                    .on_click({
                        let pdf_view = pdf_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = pdf_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.zoom_out(&ZoomOut, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(
                Button::new("zoom-level", zoom_percentage)
                    .label_size(LabelSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Reset Zoom", &ResetZoom, cx))
                    .on_click({
                        let pdf_view = pdf_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = pdf_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.reset_zoom(&ResetZoom, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(
                IconButton::new("zoom-in", IconName::Plus)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Zoom In", &ZoomIn, cx))
                    .on_click({
                        let pdf_view = pdf_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = pdf_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.zoom_in(&ZoomIn, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(
                IconButton::new("fit-to-view", IconName::Maximize)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Fit to View", &FitToView, cx))
                    .on_click({
                        let pdf_view = pdf_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = pdf_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.fit_to_view(&FitToView, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(
                IconButton::new("copy-text", IconName::Copy)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| {
                        Tooltip::for_action("Copy Document Text", &CopyDocumentText, cx)
                    })
                    .on_click({
                        let pdf_view = pdf_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = pdf_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.copy_document_text(&CopyDocumentText, window, cx);
                                });
                            }
                        }
                    }),
            )
            .into_any_element()
    }
}

impl EventEmitter<ToolbarItemEvent> for PdfViewToolbarControls {}

impl ToolbarItemView for PdfViewToolbarControls {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.pdf_view = None;
        self._subscription = None;

        if let Some(item) = active_pane_item.and_then(|i| i.downcast::<PdfViewer>()) {
            self._subscription = Some(cx.observe(&item, |_, _, cx| {
                cx.notify();
            }));
            self.pdf_view = Some(item.downgrade());
            cx.notify();
            return ToolbarItemLocation::PrimaryRight;
        }

        ToolbarItemLocation::Hidden
    }
}
