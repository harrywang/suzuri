// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! A GPUI entity that lays out and paints an ECharts option.

use std::rc::Rc;

use echan_model::{EChartsOption, Theme};
use echan_render::{Viewport, layout};
use gpui::prelude::*;
use gpui::{Context, IntoElement, Render, Window, canvas};

use crate::painter::GpuPainter;

/// An ECharts chart as a GPUI view.
///
/// The view owns the parsed option and theme. Layout runs in the canvas
/// prepaint phase against the element's measured bounds, so resizing re-lays out
/// without any view-side geometry. Painting goes through [`GpuPainter`]; the
/// canonical SVG painter is unaffected.
pub struct EChartsView {
    option: Rc<EChartsOption>,
    theme: Theme,
}

impl EChartsView {
    pub fn new(option: EChartsOption, theme: Theme) -> Self {
        Self {
            option: Rc::new(option),
            theme,
        }
    }

    /// Replaces the option and schedules a repaint.
    pub fn set_option(&mut self, option: EChartsOption, cx: &mut Context<Self>) {
        self.option = Rc::new(option);
        cx.notify();
    }

    /// Replaces the theme and schedules a repaint.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn option(&self) -> &EChartsOption {
        &self.option
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }
}

impl Render for EChartsView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let option = self.option.clone();
        let theme = self.theme.clone();
        canvas(
            move |bounds, _window, _cx| {
                let viewport =
                    Viewport::new(f64::from(bounds.size.width), f64::from(bounds.size.height));
                let laid_out = layout(&option, &theme, viewport);
                GpuPainter
                    .plan(&laid_out.scene, bounds.origin)
                    .map_err(|error| error.to_string())
            },
            move |_bounds, planned, window, cx| match planned {
                Ok(planned) => {
                    if let Err(error) = GpuPainter.paint_planned(planned, window, cx) {
                        eprintln!("echan-gpu: {error}");
                    }
                }
                Err(error) => eprintln!("echan-gpu: {error}"),
            },
        )
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_the_option_and_theme() {
        let view = EChartsView::new(EChartsOption::default(), Theme::light());
        assert_eq!(view.theme(), &Theme::light());
        assert!(view.option().series.is_empty());
    }
}
