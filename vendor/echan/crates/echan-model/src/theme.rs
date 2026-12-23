// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! General theme values (D9).
//!
//! A theme never selects fixture answers: it only supplies default colors and
//! typography. The `light` preset mirrors the ECharts 6.0.0 default tokens
//! (`src/visual/tokens.ts`); `deck-dark` is derived from the `mars-doc` demo.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    /// Canvas background; `transparent` keeps the SVG background transparent.
    pub background: String,
    pub text_color: String,
    pub text_color_secondary: String,
    /// Series-label default fill: zrender `DARK_LABEL_COLOR` (`#333`) in light
    /// mode, `LIGHT_LABEL_COLOR` (`#ccc`) in dark mode (`src/Element.ts`
    /// `getTextColor`, `src/config.ts`).
    pub label_color: String,
    /// Title subtext default (`component/title/install.ts`:
    /// `subtextStyle.color` is `tokens.color.quaternary`).
    pub text_color_quaternary: String,
    pub axis_line: String,
    pub axis_label: String,
    /// Minor-tick chrome (`tokens.color.axisTickMinor`), used by gauge ticks.
    pub axis_tick_minor: String,
    /// `tokens.color.neutral00`; gauge anchors default to this fill.
    pub neutral_00: String,
    /// `tokens.color.neutral10`; gauge axis lines default to this colour.
    pub neutral_10: String,
    pub split_line: String,
    /// `tokens.color.border`; matrix divider lines and other heavy chrome.
    pub border: String,
    /// `tokens.color.borderTint`; matrix cell borders and light chrome.
    pub border_tint: String,
    /// `tokens.color.backgroundTint`; first default `splitArea` band colour.
    pub background_tint: String,
    /// `tokens.color.backgroundTransparent`; second default band colour.
    pub background_transparent: String,
    pub font_family: String,
    pub font_size: u32,
    pub palette: Vec<String>,
}

impl Theme {
    /// ECharts 6.0.0 light defaults (`src/visual/tokens.ts`).
    pub fn light() -> Self {
        Self {
            name: "light".to_string(),
            background: "transparent".to_string(),
            text_color: "#3c3c41".to_string(),
            text_color_secondary: "#54555a".to_string(),
            label_color: "#333".to_string(),
            text_color_quaternary: "#86878c".to_string(),
            axis_line: "#54555a".to_string(),
            axis_label: "#54555a".to_string(),
            axis_tick_minor: "#6d6e73".to_string(),
            neutral_00: "#fff".to_string(),
            neutral_10: "#e8ebf0".to_string(),
            split_line: "#dbdee4".to_string(),
            border: "#b7b9be".to_string(),
            border_tint: "#cfd2d7".to_string(),
            background_tint: "rgba(234,237,245,0.5)".to_string(),
            background_transparent: "rgba(255,255,255,0)".to_string(),
            font_family: "sans-serif".to_string(),
            font_size: 12,
            palette: vec![
                "#5070dd".to_string(),
                "#b6d634".to_string(),
                "#505372".to_string(),
                "#ff994d".to_string(),
                "#0ca8df".to_string(),
                "#ffd10a".to_string(),
                "#fb628b".to_string(),
                "#785db0".to_string(),
                "#3fbe95".to_string(),
            ],
        }
    }

    /// ECharts 6.0.0 `theme/dark.js`: dark canvas, `#B9B8CE` chrome.
    pub fn dark() -> Self {
        Self {
            name: "dark".to_string(),
            background: "#100C2A".to_string(),
            text_color: "#B9B8CE".to_string(),
            text_color_secondary: "#B9B8CE".to_string(),
            label_color: "#ccc".to_string(),
            text_color_quaternary: "#98999d".to_string(),
            axis_line: "#B9B8CE".to_string(),
            axis_label: "#B9B8CE".to_string(),
            axis_tick_minor: "#b3b4b7".to_string(),
            neutral_00: "#000000".to_string(),
            neutral_10: "#171b21".to_string(),
            split_line: "#484753".to_string(),
            // `tokens.darkColor`: `modifyHSL(neutral30|neutral20, s*0.9, 1-l^1.5)`.
            border: "#5b5e64".to_string(),
            border_tint: "#3a3e44".to_string(),
            // `modifyHSL('rgba(234,237,245,0.5)', s*0.9, 1-l^1.5)`.
            background_tint: "rgba(16,20,30,0.5)".to_string(),
            background_transparent: "rgba(255,255,255,0)".to_string(),
            font_family: "sans-serif".to_string(),
            font_size: 12,
            palette: vec![
                "#4992ff".to_string(),
                "#7cffb2".to_string(),
                "#fddd60".to_string(),
                "#ff6e76".to_string(),
                "#58d9f9".to_string(),
                "#05c091".to_string(),
                "#ff8a45".to_string(),
                "#8d48e3".to_string(),
                "#dd79ff".to_string(),
            ],
        }
    }

    /// Deck preset from the `mars-doc` demo: transparent background, muted
    /// axis chrome, and the `#e8c547` accent as the first series color.
    pub fn deck_dark() -> Self {
        Self {
            name: "deck-dark".to_string(),
            background: "transparent".to_string(),
            text_color: "#edf2f4".to_string(),
            text_color_secondary: "#a0aec0".to_string(),
            label_color: "#edf2f4".to_string(),
            text_color_quaternary: "#a0aec0".to_string(),
            axis_line: "#555555".to_string(),
            axis_label: "#a0aec0".to_string(),
            axis_tick_minor: "#666666".to_string(),
            neutral_00: "#ffffff".to_string(),
            neutral_10: "#333333".to_string(),
            split_line: "#333333".to_string(),
            border: "#333333".to_string(),
            border_tint: "#444444".to_string(),
            background_tint: "rgba(16,20,30,0.5)".to_string(),
            background_transparent: "rgba(255,255,255,0)".to_string(),
            font_family: "sans-serif".to_string(),
            font_size: 12,
            palette: vec![
                "#e8c547".to_string(),
                "#7aa2f7".to_string(),
                "#9ece6a".to_string(),
                "#f7768e".to_string(),
                "#bb9af7".to_string(),
                "#7dcfff".to_string(),
                "#c8c8e8".to_string(),
            ],
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        match name {
            "light" => Some(Self::light()),
            "dark" => Some(Self::dark()),
            "deck-dark" => Some(Self::deck_dark()),
            _ => None,
        }
    }

    pub fn series_color(&self, index: usize) -> &str {
        let len = self.palette.len().max(1);
        &self.palette[index % len]
    }
}
