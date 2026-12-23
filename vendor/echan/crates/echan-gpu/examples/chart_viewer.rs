// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Interactive chart viewer for the GPUI painter.
//!
//! ```sh
//! cargo run -p echan-gpu --example chart_viewer
//! cargo run -p echan-gpu --example chart_viewer -- fixtures/p0/line-category.json
//! cargo run -p echan-gpu --example chart_viewer -- --width 800 --height 500 tests/graph_01.json
//! ```
//!
//! `]` shows the next fixture, `[` the previous one, and `Escape` quits. Without
//! path arguments the example loads every P0 and P1 fixture, sorted by path.
//! `--width` and `--height` set the window (and canvas) size in CSS pixels; the
//! defaults are 900x600.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use echan_core::parse_option;
use echan_gpu::EChartsView;
use echan_model::{EChartsOption, OperationControl, ResourceLimits, Theme};
use gpui::prelude::*;
use gpui::{
    App, Application, Bounds, Context, Entity, FocusHandle, KeyBinding, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, px, rgb, size,
};

actions!(chart_viewer, [NextChart, PreviousChart, Quit]);

const FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/LiberationSans-Regular.ttf");
const FONT_BOLD: &[u8] = include_bytes!("../../../assets/fonts/LiberationSans-Bold.ttf");

struct ChartViewer {
    focus_handle: FocusHandle,
    chart: Entity<EChartsView>,
    paths: Vec<PathBuf>,
    index: usize,
}

impl ChartViewer {
    fn new(paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let option = load_option(&paths[0]);
        println!("[1/{}] {}", paths.len(), paths[0].display());
        let chart = cx.new(|_| EChartsView::new(option, Theme::light()));
        Self {
            focus_handle,
            chart,
            paths,
            index: 0,
        }
    }

    fn show(&mut self, index: usize, cx: &mut Context<Self>) {
        let option = load_option(&self.paths[index]);
        println!(
            "[{}/{}] {}",
            index + 1,
            self.paths.len(),
            self.paths[index].display()
        );
        self.index = index;
        self.chart
            .update(cx, |chart, cx| chart.set_option(option, cx));
    }

    fn next(&mut self, _: &NextChart, _window: &mut Window, cx: &mut Context<Self>) {
        let index = (self.index + 1) % self.paths.len();
        self.show(index, cx);
    }

    fn previous(&mut self, _: &PreviousChart, _window: &mut Window, cx: &mut Context<Self>) {
        let index = (self.index + self.paths.len() - 1) % self.paths.len();
        self.show(index, cx);
    }

    fn quit(&mut self, _: &Quit, _window: &mut Window, cx: &mut Context<Self>) {
        cx.quit();
    }
}

impl Render for ChartViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0xffffff))
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::next))
            .on_action(cx.listener(Self::previous))
            .on_action(cx.listener(Self::quit))
            .child(self.chart.clone())
    }
}

fn load_option(path: &Path) -> EChartsOption {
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

fn fixture_paths() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut paths = Vec::new();
    for dir in ["fixtures/p0", "fixtures/p1"] {
        let Ok(entries) = fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("json")
                && path.file_name().and_then(|name| name.to_str()) != Some("manifest.json")
            {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

fn main() {
    let (width, height, paths) = parse_args();
    let paths = if paths.is_empty() {
        fixture_paths()
    } else {
        paths
    };
    assert!(!paths.is_empty(), "no fixture JSON files found");

    Application::new().run(move |cx: &mut App| {
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(FONT_REGULAR), Cow::Borrowed(FONT_BOLD)])
            .expect("register the bundled Liberation Sans fonts");

        cx.bind_keys([
            KeyBinding::new("]", NextChart, None),
            KeyBinding::new("[", PreviousChart, None),
            KeyBinding::new("escape", Quit, None),
        ]);

        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("echan - chart viewer")),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let viewer = cx.new(|cx| ChartViewer::new(paths, cx));
                window.focus(&viewer.read(cx).focus_handle);
                viewer
            },
        )
        .expect("open the chart viewer window");
        cx.activate(true);
    });
}

/// Parses `--width`, `--height`, and the option paths.
fn parse_args() -> (f32, f32, Vec<PathBuf>) {
    let mut width = 900.0;
    let mut height = 600.0;
    let mut paths = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--width") => width = parse_dimension(args.next(), "--width"),
            Some("--height") => height = parse_dimension(args.next(), "--height"),
            Some("--help" | "-h") => {
                println!(
                    "usage: chart_viewer [--width PX] [--height PX] [OPTION.json ...]\n\
                     \n\
                     Without option paths, loads every P0/P1 fixture.\n\
                     ] next, [ previous, Escape quits."
                );
                std::process::exit(0);
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    (width, height, paths)
}

fn parse_dimension(value: Option<std::ffi::OsString>, flag: &str) -> f32 {
    let text = value
        .and_then(|value| value.into_string().ok())
        .unwrap_or_else(|| panic!("{flag} needs a value"));
    let parsed: f32 = text
        .parse()
        .unwrap_or_else(|_| panic!("{flag} needs a number, got {text:?}"));
    assert!(
        parsed.is_finite() && parsed > 0.0,
        "{flag} must be a positive number"
    );
    parsed
}
