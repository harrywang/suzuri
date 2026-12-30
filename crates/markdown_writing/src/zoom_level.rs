//! The editor zoom in the status bar, shown only while it is not 100%.

use editor::Editor;
use gpui::{App, Pixels};
use markdown_preview::markdown_preview_view::MarkdownPreviewView;
use settings::Settings as _;
use theme_settings::{ThemeSettings, clamp_font_size, reset_buffer_font_size};
use ui::{Tooltip, prelude::*};
use workspace::{HideStatusItem, StatusItemView, item::ItemHandle};
use zed_actions::ResetBufferFontSize;

/// Nothing here observes the zoom: the font size global is private to
/// `theme_settings`, which refreshes every window when it changes.
#[derive(Default)]
pub struct ZoomLevel {
    active_item_zooms: bool,
}

struct Zoom {
    current: Pixels,
    default: Pixels,
}

impl Zoom {
    fn get(cx: &App) -> Option<Self> {
        let settings = ThemeSettings::get_global(cx);
        let current = settings.buffer_font_size(cx);
        // The current size is clamped, so an out-of-range setting would
        // otherwise read as zoomed.
        let default = clamp_font_size(settings.buffer_font_size_settings());
        (current != default).then_some(Self { current, default })
    }

    fn label(&self) -> String {
        format!("{:.0}%", self.current / self.default * 100.0)
    }

    fn description(&self) -> String {
        format!(
            "Text size {}px (default {}px)",
            f32::from(self.current),
            f32::from(self.default)
        )
    }
}

impl Render for ZoomLevel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(zoom) = Zoom::get(cx).filter(|_| self.active_item_zooms) else {
            return div();
        };
        let description = zoom.description();
        div().debug_selector(|| "zoom-level".into()).child(
            Button::new("zoom-level", zoom.label())
                .label_size(LabelSize::Small)
                .tooltip(move |_window, cx| {
                    Tooltip::with_meta(
                        "Reset Zoom",
                        Some(&ResetBufferFontSize { persist: false }),
                        description.clone(),
                        cx,
                    )
                })
                // Not dispatched as an action: the focused panel would take it
                // and reset its own font size instead.
                .on_click(|_, _window, cx| reset_buffer_font_size(cx)),
        )
    }
}

impl StatusItemView for ZoomLevel {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The markdown preview passes for the editor it previews, but zooms a
        // font size of its own.
        self.active_item_zooms = active_pane_item.is_some_and(|item| {
            item.act_as::<Editor>(cx).is_some() && item.downcast::<MarkdownPreviewView>().is_none()
        });
        cx.notify();
    }

    /// There is no setting to hide this: it is present only while zoomed, and
    /// clicking it removes it.
    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, point, px};
    use settings::SettingsStore;
    use theme_settings::{decrease_buffer_font_size, increase_buffer_font_size};

    fn label(cx: &mut TestAppContext) -> Option<String> {
        cx.update(|cx| Zoom::get(cx).map(|zoom| zoom.label()))
    }

    fn set_font_size(size: f32, cx: &mut TestAppContext) {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.theme.buffer_font_size = Some(size.into());
            });
        });
        cx.run_until_parked();
    }

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let store = SettingsStore::test(cx);
            cx.set_global(store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
        });
        set_font_size(15.0, cx);
    }

    #[gpui::test]
    fn zoom_is_relative_to_the_font_size_setting(cx: &mut TestAppContext) {
        init_test(cx);
        assert_eq!(label(cx), None);

        (0..3).for_each(|_| cx.update(increase_buffer_font_size));
        assert_eq!(label(cx).as_deref(), Some("120%"));
        assert_eq!(
            cx.update(|cx| Zoom::get(cx).map(|zoom| zoom.description()))
                .as_deref(),
            Some("Text size 18px (default 15px)")
        );

        (0..6).for_each(|_| cx.update(decrease_buffer_font_size));
        assert_eq!(label(cx).as_deref(), Some("80%"));

        cx.update(reset_buffer_font_size);
        assert_eq!(label(cx), None);

        cx.update(increase_buffer_font_size);
        assert_eq!(label(cx).as_deref(), Some("107%"));
        set_font_size(20.0, cx);
        assert_eq!(label(cx), None);

        set_font_size(1.0, cx);
        assert_eq!(label(cx), None);
    }

    #[gpui::test]
    fn zooming_redraws_the_status_item(cx: &mut TestAppContext) {
        init_test(cx);
        let (_, cx) = cx.add_window_view(|_, _| ZoomLevel {
            active_item_zooms: true,
        });
        cx.run_until_parked();
        let button = |cx: &mut gpui::VisualTestContext| cx.debug_bounds("zoom-level");
        assert!(button(cx).is_none());

        cx.update(|_, cx| increase_buffer_font_size(cx));
        cx.run_until_parked();
        let bounds = button(cx).expect("the zoom shows once it is not 100%");

        // As the window's root the item is stretched, so its center is not on
        // the button.
        let inside_button = bounds.origin + point(px(8.0), px(8.0));
        cx.simulate_click(inside_button, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(button(cx).is_none());
        assert_eq!(label(cx), None);
    }
}
