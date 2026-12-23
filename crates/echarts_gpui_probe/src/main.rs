//! GPUI compatibility probe: compiles `echan-gpu` against Suzuri's GPUI.
//!
//! ```sh
//! cargo run -p echarts_gpui_probe -- /path/to/option.json
//! ```
//!
//! The probe exists only in the Suzuri working copy. It proves that the same
//! `echan-gpu` source builds against both crates.io `gpui 0.2.2` and Suzuri's
//! path crate, without changing GPUI itself.

use std::borrow::Cow;
use std::fs;
use std::path::PathBuf;

use echan_core::parse_option;
use echan_gpu::EChartsView;
use echan_model::{EChartsOption, OperationControl, ResourceLimits, Theme};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, rgb, size,
};

const FONT_REGULAR: &[u8] =
    include_bytes!("../../../vendor/echan/assets/fonts/LiberationSans-Regular.ttf");
const FONT_BOLD: &[u8] =
    include_bytes!("../../../vendor/echan/assets/fonts/LiberationSans-Bold.ttf");

struct Probe {
    focus_handle: FocusHandle,
    chart: Entity<EChartsView>,
}

impl Probe {
    fn new(option: EChartsOption, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            chart: cx.new(|_| EChartsView::new(option, Theme::light())),
        }
    }
}

impl Render for Probe {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0xffffff))
            .track_focus(&self.focus_handle)
            .child(self.chart.clone())
    }
}

fn load_option(path: &PathBuf) -> EChartsOption {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let parsed = parse_option(
        &text,
        &ResourceLimits::default(),
        &OperationControl::default(),
    )
    .unwrap_or_else(|diagnostic| panic!("{}: {diagnostic}", path.display()));
    for diagnostic in &parsed.diagnostics {
        eprintln!("{}: {diagnostic}", path.display());
    }
    parsed.option
}

fn main() {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .expect("usage: echarts_gpui_probe OPTION.json");
    let option = load_option(&path);

    gpui_platform::application().run(move |cx: &mut App| {
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(FONT_REGULAR), Cow::Borrowed(FONT_BOLD)])
            .expect("register the bundled Liberation Sans fonts");

        let bounds = Bounds::centered(None, size(px(900.), px(600.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("echan - GPUI compatibility probe")),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_window, cx| cx.new(|cx| Probe::new(option, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
