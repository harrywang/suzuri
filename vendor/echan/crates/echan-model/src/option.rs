// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Subset of the ECharts 6.0.0 option contract used by the P0 deck corpus.
//!
//! Every struct keeps unknown keys in `extra` so validation can report them
//! instead of dropping them. Values that ECharts accepts as "either a single
//! object or an array" are modelled explicitly so the array form can be
//! diagnosed with a phase instead of failing deserialization.

use std::collections::BTreeMap;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A number in pixels or a percentage string such as `"10%"`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Px(f64),
    Percent(f64),
}

impl Length {
    pub fn resolve(self, total: f64) -> f64 {
        match self {
            Length::Px(v) => v,
            Length::Percent(p) => total * p / 100.0,
        }
    }
}

impl<'de> Deserialize<'de> for Length {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::Number(number) => number
                .as_f64()
                .map(Length::Px)
                .ok_or_else(|| de::Error::custom("expected a finite number")),
            Value::String(text) => {
                // ECharts parses these with `parseFloat` (`util/number.ts`
                // `parsePercent`), so `"17%%"` in the deck still means 17%.
                if text.contains('%') {
                    parse_number_prefix(&text)
                        .map(Length::Percent)
                        .ok_or_else(|| de::Error::custom(format!("invalid percentage {text:?}")))
                } else {
                    parse_number_prefix(&text)
                        .map(Length::Px)
                        .ok_or_else(|| de::Error::custom(format!("invalid length {text:?}")))
                }
            }
            other => Err(de::Error::custom(format!(
                "expected a number or percentage, found {other}"
            ))),
        }
    }
}

/// Longest numeric prefix, mirroring JavaScript's `parseFloat`.
fn parse_number_prefix(text: &str) -> Option<f64> {
    let trimmed = text.trim_start();
    let bytes = trimmed.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end += 1;
    }
    let mut digits = 0;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
        digits += 1;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
        let mut exponent_end = end + 1;
        if matches!(bytes.get(exponent_end), Some(b'+' | b'-')) {
            exponent_end += 1;
        }
        let mut exponent_digits = 0;
        while exponent_end < bytes.len() && bytes[exponent_end].is_ascii_digit() {
            exponent_end += 1;
            exponent_digits += 1;
        }
        if exponent_digits > 0 {
            end = exponent_end;
        }
    }
    trimmed[..end].parse::<f64>().ok()
}

/// Alignment keyword or pixel/percentage offset used by title and legend.
///
/// ECharts accepts `"center"`, `"left"`, `"right"`, `"top"`, `"bottom"` in
/// addition to lengths; the deck relies on `"center"` (for example
/// `title.left: "center"`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    Start,
    Center,
    End,
    Px(f64),
    Percent(f64),
}

impl Position {
    /// Resolve against the canvas extent. `Start`/`End` mean the near/far edge.
    pub fn resolve(self, total: f64) -> f64 {
        match self {
            Position::Start => 0.0,
            Position::Center => total / 2.0,
            Position::End => total,
            Position::Px(value) => value,
            Position::Percent(percent) => total * percent / 100.0,
        }
    }
}

impl<'de> Deserialize<'de> for Position {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::Number(number) => number
                .as_f64()
                .map(Position::Px)
                .ok_or_else(|| de::Error::custom("expected a finite number")),
            Value::String(text) => match text.trim() {
                "left" | "top" | "start" => Ok(Position::Start),
                "center" | "middle" => Ok(Position::Center),
                "right" | "bottom" | "end" => Ok(Position::End),
                other => {
                    if other.contains('%') {
                        parse_number_prefix(other)
                            .map(Position::Percent)
                            .ok_or_else(|| {
                                de::Error::custom(format!("invalid percentage {other:?}"))
                            })
                    } else {
                        parse_number_prefix(other)
                            .map(Position::Px)
                            .ok_or_else(|| de::Error::custom(format!("invalid position {other:?}")))
                    }
                }
            },
            other => Err(de::Error::custom(format!(
                "expected a position keyword, number, or percentage, found {other}"
            ))),
        }
    }
}

/// `show` accepts a boolean or the string `"auto"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowOrAuto {
    Bool(bool),
    Auto,
}

impl<'de> Deserialize<'de> for ShowOrAuto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Keyword(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bool(value) => Ok(ShowOrAuto::Bool(value)),
            Raw::Keyword(keyword) if keyword == "auto" => Ok(ShowOrAuto::Auto),
            Raw::Keyword(other) => Err(de::Error::custom(format!(
                "expected true, false, or \"auto\", found {other:?}"
            ))),
        }
    }
}

impl ShowOrAuto {
    pub fn is_auto(self) -> bool {
        matches!(self, ShowOrAuto::Auto)
    }
}

/// `boundaryGap` is a boolean for category axes and a pair for value axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoundaryGap {
    Bool(bool),
    Pair(f64, f64),
}

impl<'de> Deserialize<'de> for BoundaryGap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Pair([f64; 2]),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bool(value) => Ok(BoundaryGap::Bool(value)),
            Raw::Pair([start, end]) => Ok(BoundaryGap::Pair(start, end)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AxisType {
    Value,
    Category,
    Time,
    Log,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NameLocation {
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineType {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Smooth {
    Bool(bool),
    Ratio(f64),
}

impl Smooth {
    pub fn is_enabled(self) -> bool {
        match self {
            Smooth::Bool(value) => value,
            Smooth::Ratio(value) => value > 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum SymbolSize {
    Uniform(f64),
    Pair(f64, f64),
}

impl SymbolSize {
    pub fn width(self) -> f64 {
        match self {
            SymbolSize::Uniform(value) => value,
            SymbolSize::Pair(width, _) => width,
        }
    }

    pub fn height(self) -> f64 {
        match self {
            SymbolSize::Uniform(value) => value,
            SymbolSize::Pair(_, height) => height,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ColorValue {
    String(String),
    Object {
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        opacity: Option<f64>,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
}

impl ColorValue {
    pub fn color(&self) -> Option<&str> {
        match self {
            ColorValue::String(value) => Some(value),
            ColorValue::Object { color, .. } => color.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TextStyle {
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(rename = "fontFamily", default)]
    pub font_family: Option<String>,
    #[serde(rename = "fontWeight", default)]
    pub font_weight: Option<String>,
    #[serde(default)]
    pub opacity: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// zrender shadow style (`shadowColor`, `shadowBlur`, `shadowOffsetX/Y`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ShadowStyle {
    #[serde(rename = "shadowColor", default)]
    pub shadow_color: Option<String>,
    #[serde(rename = "shadowBlur", default)]
    pub shadow_blur: Option<f64>,
    #[serde(rename = "shadowOffsetX", default)]
    pub shadow_offset_x: Option<f64>,
    #[serde(rename = "shadowOffsetY", default)]
    pub shadow_offset_y: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LineStyle {
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(rename = "type", default)]
    pub line_type: Option<LineType>,
    #[serde(default)]
    pub opacity: Option<f64>,
    #[serde(flatten)]
    pub shadow: ShadowStyle,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ItemStyle {
    #[serde(default)]
    pub color: Option<String>,
    /// Candlestick "down" body color (`color0`); `open > close`.
    #[serde(default)]
    pub color0: Option<String>,
    #[serde(default)]
    pub opacity: Option<f64>,
    #[serde(rename = "borderColor", default)]
    pub border_color: Option<String>,
    /// Candlestick "down" border color (`borderColor0`); `open > close`.
    #[serde(rename = "borderColor0", default)]
    pub border_color0: Option<String>,
    /// Candlestick doji border color (`borderColorDoji`); overrides the sign
    /// colour when `open == close`
    /// (`chart/candlestick/candlestickLayout.ts#getSign`).
    #[serde(rename = "borderColorDoji", default)]
    pub border_color_doji: Option<String>,
    #[serde(rename = "borderWidth", default)]
    pub border_width: Option<f64>,
    #[serde(rename = "borderRadius", default)]
    pub border_radius: Option<Value>,
    #[serde(flatten)]
    pub shadow: ShadowStyle,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AreaStyle {
    /// A colour string or a gradient object (`{ type: 'radial', ... }`).
    #[serde(default)]
    pub color: Option<Value>,
    #[serde(default)]
    pub opacity: Option<f64>,
    #[serde(default)]
    pub origin: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl AreaStyle {
    /// The opaque colour string when `color` is a plain colour.
    pub fn color_string(&self) -> Option<&str> {
        self.color.as_ref().and_then(Value::as_str)
    }
}

/// `series.gauge.axisLine` (`chart/gauge/GaugeSeries.ts`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeAxisLine {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "roundCap", default)]
    pub round_cap: Option<bool>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<GaugeAxisLineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `axisLine.lineStyle`: `color` is a list of `[percent, color]` stops, not a
/// single colour.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeAxisLineStyle {
    #[serde(default)]
    pub color: Option<Vec<(f64, String)>>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(flatten)]
    pub shadow: ShadowStyle,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.progress`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeProgress {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub overlap: Option<bool>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(rename = "roundCap", default)]
    pub round_cap: Option<bool>,
    #[serde(default)]
    pub clip: Option<bool>,
    #[serde(rename = "itemStyle", default)]
    pub item_style: Option<ItemStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.splitLine`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeSplitLine {
    #[serde(default)]
    pub show: Option<bool>,
    /// Number or percentage string of the gauge radius.
    #[serde(default)]
    pub length: Option<Value>,
    #[serde(default)]
    pub distance: Option<f64>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.axisTick` (minor ticks between split lines).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeAxisTick {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "splitNumber", default)]
    pub split_number: Option<f64>,
    #[serde(default)]
    pub length: Option<Value>,
    #[serde(default)]
    pub distance: Option<f64>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.axisLabel`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeAxisLabel {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub distance: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(default)]
    pub formatter: Option<String>,
    /// `rotate: 'tangential' | 'radial' | number` (`GaugeSeries.ts`).
    #[serde(default)]
    pub rotate: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.pointer`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugePointer {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "showAbove", default)]
    pub show_above: Option<bool>,
    /// `path://` icon; when absent zrender draws its built-in pointer.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub length: Option<Value>,
    #[serde(rename = "offsetCenter", default)]
    pub offset_center: Option<[Value; 2]>,
    #[serde(rename = "keepAspect", default)]
    pub keep_aspect: Option<bool>,
    #[serde(rename = "itemStyle", default)]
    pub item_style: Option<ItemStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.anchor`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeAnchor {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "showAbove", default)]
    pub show_above: Option<bool>,
    #[serde(default)]
    pub size: Option<f64>,
    /// `"circle"` (default) or a `path://` icon.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(rename = "offsetCenter", default)]
    pub offset_center: Option<[Value; 2]>,
    #[serde(rename = "keepAspect", default)]
    pub keep_aspect: Option<bool>,
    #[serde(rename = "itemStyle", default)]
    pub item_style: Option<ItemStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.title` (the data item's name under the pointer).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeTitle {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "offsetCenter", default)]
    pub offset_center: Option<[Value; 2]>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(rename = "fontWeight", default)]
    pub font_weight: Option<String>,
    #[serde(default)]
    pub formatter: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `series.gauge.detail` (the value under the pointer).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GaugeDetail {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "offsetCenter", default)]
    pub offset_center: Option<[Value; 2]>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(rename = "fontWeight", default)]
    pub font_weight: Option<String>,
    #[serde(default)]
    pub formatter: Option<String>,
    #[serde(rename = "backgroundColor", default)]
    pub background_color: Option<String>,
    #[serde(rename = "borderColor", default)]
    pub border_color: Option<String>,
    #[serde(rename = "borderWidth", default)]
    pub border_width: Option<f64>,
    #[serde(default)]
    pub width: Option<Value>,
    #[serde(default)]
    pub height: Option<Value>,
    #[serde(default)]
    pub padding: Option<Value>,
    #[serde(rename = "lineHeight", default)]
    pub line_height: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Label {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub formatter: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(rename = "fontWeight", default)]
    pub font_weight: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub distance: Option<f64>,
    /// Text alignment (`label.align`), used by `markLine` end labels.
    #[serde(default)]
    pub align: Option<String>,
    /// Pie label anchor strategy (`'none' | 'labelLine' | 'edge'`).
    #[serde(rename = "alignTo", default)]
    pub align_to: Option<String>,
    /// Gap between the label line's end and the text
    /// (`chart/pie/PieSeries.ts`, `distanceToLabelLine`).
    #[serde(rename = "distanceToLabelLine", default)]
    pub distance_to_label_line: Option<f64>,
    /// Minimum distance between an `alignTo: 'edge'` label and the viewport edge.
    #[serde(rename = "edgeDistance", default)]
    pub edge_distance: Option<Length>,
    /// Margin kept between a shifted label and the viewport edge.
    #[serde(rename = "bleedMargin", default)]
    pub bleed_margin: Option<f64>,
    #[serde(default)]
    pub rotate: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Pie label guide line (`chart/pie/PieSeries.ts`, `labelLine`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LabelLine {
    #[serde(default)]
    pub show: Option<bool>,
    /// First segment length; ECharts resolves percentages against the view
    /// width (`chart/pie/labelLayout.ts`).
    #[serde(default)]
    pub length: Option<Length>,
    #[serde(rename = "length2", default)]
    pub length2: Option<Length>,
    #[serde(rename = "minTurnAngle", default)]
    pub min_turn_angle: Option<f64>,
    #[serde(rename = "maxSurfaceAngle", default)]
    pub max_surface_angle: Option<f64>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AxisLabel {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(default)]
    pub formatter: Option<String>,
    #[serde(default)]
    pub margin: Option<f64>,
    #[serde(default)]
    pub rotate: Option<f64>,
    #[serde(default)]
    pub interval: Option<Value>,
    #[serde(default)]
    pub inside: Option<bool>,
    #[serde(rename = "hideOverlap", default)]
    pub hide_overlap: Option<bool>,
    /// `null` keeps both outermost labels unless they overlap; `true` keeps the
    /// outermost one and hides its neighbour; `false` always hides the
    /// outermost one (`component/axis/AxisBuilder.ts#fixMinMaxLabelShow`).
    #[serde(rename = "showMinLabel", default)]
    pub show_min_label: Option<bool>,
    /// Max-side counterpart of `showMinLabel`.
    #[serde(rename = "showMaxLabel", default)]
    pub show_max_label: Option<bool>,
    /// Extra space around a label used by overlap handling and the 6.0
    /// outer-bounds pass; `[top, right, bottom, left]` after normalization
    /// (`axisDefault.ts` default `[0, 3]`).
    #[serde(rename = "textMargin", default)]
    pub text_margin: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AxisLine {
    #[serde(default)]
    pub show: Option<ShowOrAuto>,
    /// `onZero: false` keeps the axis line on the grid edge even when the
    /// opposite value axis crosses zero (`AxisModel.onZero`, default true).
    #[serde(rename = "onZero", default)]
    pub on_zero: Option<bool>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AxisTick {
    #[serde(default)]
    pub show: Option<ShowOrAuto>,
    #[serde(default)]
    pub length: Option<f64>,
    #[serde(rename = "alignWithLabel", default)]
    pub align_with_label: Option<bool>,
    #[serde(default)]
    pub inside: Option<bool>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SplitLine {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `axis.splitArea` (`coord/axisDefault.ts`): alternating bands between ticks.
///
/// `areaStyle.color` accepts one colour or a colour array; ECharts cycles the
/// array across the bands (`component/axis/axisSplitHelper.ts`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SplitArea {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "areaStyle", default)]
    pub area_style: Option<SplitAreaStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SplitAreaStyle {
    #[serde(default)]
    pub color: Option<Value>,
    #[serde(default)]
    pub opacity: Option<f64>,
    #[serde(flatten)]
    pub shadow: ShadowStyle,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MinorTick {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(rename = "splitNumber", default)]
    pub split_number: Option<f64>,
    #[serde(default)]
    pub length: Option<f64>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Axis {
    #[serde(rename = "type", default)]
    pub axis_type: Option<AxisType>,
    /// `show: false` removes the whole axis view — line, ticks, labels, split
    /// lines and name — while the coordinate system keeps its extent
    /// (`coord/axisDefault.ts` defaults it to `true`; `CartesianAxisView#render`
    /// returns early when `shouldAxisShow` is false).
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub data: Vec<Value>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// `scale: true` disables ECharts' default zero inclusion on value axes.
    #[serde(default)]
    pub scale: Option<bool>,
    #[serde(rename = "splitNumber", default)]
    pub split_number: Option<f64>,
    /// Explicit tick interval. ECharts applies it after the nice extent
    /// (`axisHelper.ts#niceScaleExtent` → `Interval.ts#setInterval`), which is
    /// how the deck fixes the polar angle axis to 30° steps.
    #[serde(default)]
    pub interval: Option<Value>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "nameLocation", default)]
    pub name_location: Option<NameLocation>,
    #[serde(rename = "nameGap", default)]
    pub name_gap: Option<f64>,
    #[serde(rename = "nameTextStyle", default)]
    pub name_text_style: Option<TextStyle>,
    #[serde(rename = "axisLabel", default)]
    pub axis_label: Option<AxisLabel>,
    #[serde(rename = "axisLine", default)]
    pub axis_line: Option<AxisLine>,
    #[serde(rename = "axisTick", default)]
    pub axis_tick: Option<AxisTick>,
    #[serde(rename = "splitLine", default)]
    pub split_line: Option<SplitLine>,
    #[serde(rename = "splitArea", default)]
    pub split_area: Option<SplitArea>,
    #[serde(rename = "minorTick", default)]
    pub minor_tick: Option<MinorTick>,
    #[serde(rename = "boundaryGap", default)]
    pub boundary_gap: Option<BoundaryGap>,
    #[serde(default)]
    pub position: Option<String>,
    /// `log` base; ECharts defaults to 10 (`coord/axisDefault.ts`, `logAxis`).
    #[serde(rename = "logBase", default)]
    pub log_base: Option<f64>,
    /// Angle-axis start in degrees (default 90, `component/polar/install.ts`).
    #[serde(rename = "startAngle", default)]
    pub start_angle: Option<f64>,
    #[serde(rename = "endAngle", default)]
    pub end_angle: Option<f64>,
    /// Angle-axis direction; `false` reverses the sweep
    /// (`coord/polar/polarCreator.ts`).
    #[serde(default)]
    pub clockwise: Option<bool>,
    #[serde(default)]
    pub inverse: Option<bool>,
    /// Grid this axis belongs to (`CartesianAxisModel.gridIndex`, default 0).
    #[serde(rename = "gridIndex", default)]
    pub grid_index: Option<usize>,
    /// Component id (`AxisModel.id`), used by series `xAxisId`/`yAxisId`.
    #[serde(default)]
    pub id: Option<String>,
    /// Grid id (`CartesianAxisModel.gridId`), the matrix grid binding key.
    #[serde(rename = "gridId", default)]
    pub grid_id: Option<String>,
    /// Parallel dimension (`ParallelAxisModel.dim`).
    #[serde(default)]
    pub dim: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum AxisOption {
    One(Box<Axis>),
    Many(Vec<Axis>),
}

impl Axis {
    /// Numeric `interval`; `"auto"` (the default) is not an explicit interval.
    pub fn explicit_interval(&self) -> Option<f64> {
        self.interval
            .as_ref()
            .and_then(Value::as_f64)
            .filter(|value| *value > 0.0)
    }
}

impl AxisOption {
    pub fn primary(&self) -> &Axis {
        match self {
            AxisOption::One(axis) => axis,
            AxisOption::Many(axes) => axes.first().expect("non-empty axis array"),
        }
    }

    pub fn is_many(&self) -> bool {
        matches!(self, AxisOption::Many(_))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Grid {
    /// Grid sides accept the same keyword/length forms as `title`/`legend`;
    /// the deck's Smith charts use `left: "center"` with an explicit `width`.
    #[serde(default)]
    pub left: Option<Position>,
    #[serde(default)]
    pub right: Option<Position>,
    #[serde(default)]
    pub top: Option<Position>,
    #[serde(default)]
    pub bottom: Option<Position>,
    #[serde(default)]
    pub width: Option<Length>,
    #[serde(default)]
    pub height: Option<Length>,
    #[serde(rename = "containLabel", default)]
    pub contain_label: Option<bool>,
    /// `GridModel.outerBoundsMode` (6.0): `"auto"` (default) shrinks the grid
    /// until the axis labels and names stay inside `outerBounds` (the canvas by
    /// default); `"same"` uses the grid rect itself; `"none"` disables the pass.
    #[serde(rename = "outerBoundsMode", default)]
    pub outer_bounds_mode: Option<String>,
    /// Constraint rect for the outer-bounds pass, resolved against the
    /// viewport. Missing sides default to `0`, so `{left: 0, right: 0, top: 0,
    /// bottom: 0}` is the whole canvas (`OUTER_BOUNDS_DEFAULT`).
    #[serde(rename = "outerBounds", default)]
    pub outer_bounds: Option<Box<Grid>>,
    /// `"all"` (default) contains labels and names; `"axisLabel"` contains the
    /// labels only; `"auto"`/null behaves as `"all"` here (`Grid.ts`).
    #[serde(rename = "outerBoundsContain", default)]
    pub outer_bounds_contain: Option<String>,
    /// Minimum grid width/height kept by the shrink (`outerBoundsClampWidth`,
    /// `outerBoundsClampHeight`); a number in px or a percentage of the
    /// original grid size. Defaults to `"25%"`.
    #[serde(rename = "outerBoundsClampWidth", default)]
    pub outer_bounds_clamp_width: Option<Value>,
    #[serde(rename = "outerBoundsClampHeight", default)]
    pub outer_bounds_clamp_height: Option<Value>,
    #[serde(rename = "backgroundColor", default)]
    pub background_color: Option<ColorValue>,
    #[serde(default)]
    pub show: Option<bool>,
    /// Coordinate system this grid draws in (`GridModel.coordinateSystem`).
    /// `"matrix"` binds the grid to a `matrix` cell through `coord`.
    #[serde(rename = "coordinateSystem", default)]
    pub coordinate_system: Option<String>,
    /// Matrix cell locator (`matrixCoordHelper.ts#parseCoordRangeOption`):
    /// `[x, y]`, where each entry is a category value, a non-negative
    /// ordinal, or a negative header locator (for example `[-1, -1]`).
    #[serde(default)]
    pub coord: Option<Value>,
    /// Component id; axes bind to the grid through `gridId`.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `grid` accepts a single object or an array (`GridModel`), like the axes.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum GridOption {
    One(Box<Grid>),
    Many(Vec<Grid>),
}

impl GridOption {
    pub fn grids(&self) -> &[Grid] {
        match self {
            GridOption::One(grid) => std::slice::from_ref(grid),
            GridOption::Many(grids) => grids,
        }
    }

    pub fn get(&self, index: usize) -> Option<&Grid> {
        self.grids().get(index)
    }
}

/// Label styling shared by matrix cells (`MatrixModel.ts`
/// `MatrixCellStyleOption.label`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MatrixLabel {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One `matrix.x.data` / `matrix.y.data` entry: a bare string or an object
/// (`MatrixDimensionCellOption`). `children` makes the dimension a tree.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum MatrixDimensionCell {
    Text(String),
    Object(Box<MatrixDimensionCellObject>),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MatrixDimensionCellObject {
    #[serde(default)]
    pub value: Option<String>,
    /// Leaf size on this dimension (column width for `x`, row height for `y`);
    /// percentages resolve against the matrix extent
    /// (`MatrixDimensionCellOption.size`).
    #[serde(default)]
    pub size: Option<Length>,
    #[serde(default)]
    pub children: Vec<MatrixDimensionCell>,
    #[serde(default)]
    pub label: Option<MatrixLabel>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl MatrixDimensionCell {
    pub fn object(&self) -> Option<MatrixDimensionCellObject> {
        match self {
            MatrixDimensionCell::Text(value) => Some(MatrixDimensionCellObject {
                value: Some(value.clone()),
                ..MatrixDimensionCellObject::default()
            }),
            MatrixDimensionCell::Object(object) => Some((**object).clone()),
        }
    }
}

/// `matrix.levels[i]` — per-tree-level defaults (`MatrixDimensionLevelOption`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MatrixLevel {
    #[serde(rename = "levelSize", default)]
    pub level_size: Option<Length>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `matrix.x` / `matrix.y` (`MatrixDimensionOption`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MatrixDimension {
    #[serde(default)]
    pub data: Vec<MatrixDimensionCell>,
    /// Default header thickness of this dimension's levels
    /// (`MatrixDimensionOption.levelSize`).
    #[serde(rename = "levelSize", default)]
    pub level_size: Option<Length>,
    #[serde(default)]
    pub levels: Option<Vec<Option<MatrixLevel>>>,
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub label: Option<MatrixLabel>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A `matrix.body.data` / `matrix.corner.data` entry
/// (`MatrixBodyCornerCellOption`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MatrixBodyCell {
    #[serde(default)]
    pub value: Option<String>,
    /// `[x, y]` locator; `null` entries cover the whole column/row when
    /// `coordClamp` is set.
    #[serde(default)]
    pub coord: Option<Value>,
    #[serde(rename = "coordClamp", default)]
    pub coord_clamp: Option<bool>,
    #[serde(rename = "mergeCells", default)]
    pub merge_cells: Option<bool>,
    #[serde(default)]
    pub label: Option<MatrixLabel>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `matrix.body` / `matrix.corner` (`MatrixBodyOption`, `MatrixCornerOption`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MatrixBody {
    #[serde(default)]
    pub data: Vec<MatrixBodyCell>,
    #[serde(default)]
    pub label: Option<MatrixLabel>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `matrix` component (`coord/matrix/MatrixModel.ts`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Matrix {
    #[serde(default)]
    pub x: Option<MatrixDimension>,
    #[serde(default)]
    pub y: Option<MatrixDimension>,
    #[serde(default)]
    pub body: Option<MatrixBody>,
    #[serde(default)]
    pub corner: Option<MatrixBody>,
    #[serde(default)]
    pub left: Option<Position>,
    #[serde(default)]
    pub right: Option<Position>,
    #[serde(default)]
    pub top: Option<Position>,
    #[serde(default)]
    pub bottom: Option<Position>,
    #[serde(default)]
    pub width: Option<Length>,
    #[serde(default)]
    pub height: Option<Length>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Radius {
    One(Length),
    Pair(Vec<Length>),
}

/// `polar` component (`src/coord/polar/PolarModel.ts`).
///
/// Defaults: `center: ['50%', '50%']`, `radius: '80%'`; a single radius means
/// `[0, radius]` (`polarCreator.ts#resizePolar`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Polar {
    #[serde(default)]
    pub center: Option<[Length; 2]>,
    #[serde(default)]
    pub radius: Option<Radius>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One radar indicator (`RadarModel.ts#RadarIndicatorOption`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RadarIndicator {
    #[serde(default)]
    pub name: Option<String>,
    /// Deprecated alias for `name` (`RadarModel.ts` keeps it for compatibility).
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl RadarIndicator {
    pub fn label(&self) -> Option<&str> {
        self.name.as_deref().or(self.text.as_deref())
    }
}

/// `radar.axisName` (`coord/radar/RadarModel.ts`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RadarAxisName {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub formatter: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(rename = "fontSize", default)]
    pub font_size: Option<f64>,
    #[serde(rename = "fontWeight", default)]
    pub font_weight: Option<String>,
    #[serde(rename = "backgroundColor", default)]
    pub background_color: Option<String>,
    #[serde(rename = "borderColor", default)]
    pub border_color: Option<String>,
    #[serde(rename = "borderWidth", default)]
    pub border_width: Option<f64>,
    #[serde(rename = "borderRadius", default)]
    pub border_radius: Option<Value>,
    #[serde(default)]
    pub padding: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `radar` component (`coord/radar/RadarModel.ts`).
///
/// Defaults: `center: ['50%', '50%']`, `radius: '50%'`, `startAngle: 90`,
/// `splitNumber: 5`, `shape: 'polygon'`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Radar {
    #[serde(default)]
    pub indicator: Vec<RadarIndicator>,
    #[serde(default)]
    pub center: Option<[Length; 2]>,
    #[serde(default)]
    pub radius: Option<Radius>,
    #[serde(rename = "startAngle", default)]
    pub start_angle: Option<f64>,
    #[serde(rename = "splitNumber", default)]
    pub split_number: Option<f64>,
    #[serde(default)]
    pub shape: Option<String>,
    /// `scale` (default `false`): when false the indicator extent crosses zero
    /// (`coord/axisModelCommonMixin.ts#getNeedCrossZero`).
    #[serde(default)]
    pub scale: Option<bool>,
    #[serde(rename = "axisName", default)]
    pub axis_name: Option<RadarAxisName>,
    #[serde(rename = "axisNameGap", default)]
    pub axis_name_gap: Option<f64>,
    #[serde(rename = "axisLine", default)]
    pub axis_line: Option<AxisLine>,
    #[serde(rename = "axisTick", default)]
    pub axis_tick: Option<AxisTick>,
    #[serde(rename = "axisLabel", default)]
    pub axis_label: Option<AxisLabel>,
    #[serde(rename = "splitLine", default)]
    pub split_line: Option<SplitLine>,
    #[serde(rename = "splitArea", default)]
    pub split_area: Option<SplitArea>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RadarOption {
    One(Box<Radar>),
    Many(Vec<Radar>),
}

impl RadarOption {
    pub fn all(&self) -> &[Radar] {
        match self {
            RadarOption::One(radar) => std::slice::from_ref(radar),
            RadarOption::Many(radars) => radars,
        }
    }

    pub fn get(&self, index: usize) -> Option<&Radar> {
        self.all().get(index).or_else(|| self.all().first())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Title {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub subtext: Option<String>,
    #[serde(default)]
    pub left: Option<Position>,
    #[serde(default)]
    pub top: Option<Position>,
    #[serde(rename = "textStyle", default)]
    pub text_style: Option<TextStyle>,
    #[serde(rename = "subtextStyle", default)]
    pub subtext_style: Option<TextStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum TitleOption {
    One(Box<Title>),
    Many(Vec<Title>),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Legend {
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub data: Vec<Value>,
    #[serde(default)]
    pub top: Option<Position>,
    #[serde(default)]
    pub left: Option<Position>,
    #[serde(default)]
    pub right: Option<Position>,
    #[serde(default)]
    pub bottom: Option<Position>,
    #[serde(default)]
    pub orient: Option<String>,
    #[serde(rename = "textStyle", default)]
    pub text_style: Option<TextStyle>,
    #[serde(rename = "itemWidth", default)]
    pub item_width: Option<f64>,
    #[serde(rename = "itemHeight", default)]
    pub item_height: Option<f64>,
    #[serde(rename = "itemGap", default)]
    pub item_gap: Option<f64>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(rename = "itemStyle", default)]
    pub item_style: Option<ItemStyle>,
    /// `legend.backgroundColor`; the box is painted only when this or
    /// `borderWidth` is set (`component/helper/listComponent.ts#makeBackground`).
    #[serde(rename = "backgroundColor", default)]
    pub background_color: Option<String>,
    #[serde(rename = "borderColor", default)]
    pub border_color: Option<String>,
    #[serde(rename = "borderWidth", default)]
    pub border_width: Option<f64>,
    /// Number of pixels, or CSS-style `[top, right, bottom, left]`
    /// (`util/format.ts#normalizeCssArray`); default 5.
    #[serde(default)]
    pub padding: Option<Value>,
    /// Corner radius of the background box; a scalar or per-corner array
    /// (`zrender/graphic/shape/Rect`).
    #[serde(rename = "borderRadius", default)]
    pub border_radius: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum LegendOption {
    One(Box<Legend>),
    Many(Vec<Legend>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum NumericValue {
    Number(f64),
    Array(Vec<f64>),
}

impl Default for NumericValue {
    /// A tree node may omit `value` and derive it from its children
    /// (`data/Tree.ts#completeTreeValue`); `NaN` marks that state.
    fn default() -> Self {
        NumericValue::Number(f64::NAN)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct NamedData {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub value: NumericValue,
    /// Nested data (`sunburst`, `tree`); the value of a parent without its own
    /// `value` is the sum of its children (`data/Tree.ts`).
    #[serde(default)]
    pub children: Vec<Box<NamedData>>,
    /// Per-item style (`{ name, value, itemStyle: { color } }`), used by pie
    /// `colorBy: 'data'` and other data-driven colouring. Boxed to keep
    /// `DataItem` small.
    #[serde(rename = "itemStyle", default)]
    pub item_style: Option<Box<ItemStyle>>,
    /// Radar data items carry their own symbol and line/area styles
    /// (`RadarView.ts` reads them from the data-item model).
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(rename = "symbolSize", default)]
    pub symbol_size: Option<SymbolSize>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<Box<LineStyle>>,
    #[serde(rename = "areaStyle", default)]
    pub area_style: Option<Box<AreaStyle>>,
    #[serde(default)]
    pub label: Option<Box<Label>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum DataItem {
    Number(f64),
    Array(Vec<f64>),
    /// Arrays that mix numbers with `null` or strings (`[9, 55, null, …,
    /// "北京"]`). ECharts dimensions are typed per item; a category dimension
    /// can carry a string next to numeric coordinates.
    Mixed(Vec<Value>),
    Object(NamedData),
    Text(String),
}

impl DataItem {
    /// First numeric component, or `None` for null/`-`.
    pub fn value(&self) -> Option<f64> {
        match self {
            DataItem::Number(value) => Some(*value),
            DataItem::Array(values) => values.last().copied(),
            DataItem::Mixed(values) => values.iter().rev().find_map(Value::as_f64),
            DataItem::Object(named) => match &named.value {
                NumericValue::Number(value) => Some(*value),
                NumericValue::Array(values) => values.last().copied(),
            },
            DataItem::Text(text) => text.parse::<f64>().ok(),
        }
    }

    /// Pair component at `index` (0 = x, 1 = y) when the item is a pair/array.
    pub fn pair(&self, index: usize) -> Option<f64> {
        match self {
            DataItem::Array(values) => values.get(index).copied(),
            DataItem::Mixed(values) => values.get(index).and_then(Value::as_f64),
            DataItem::Object(named) => match &named.value {
                NumericValue::Array(values) => values.get(index).copied(),
                NumericValue::Number(_) => None,
            },
            _ => None,
        }
    }

    /// Numeric component at `index` (parallel-coordinate dimensions and
    /// `visualMap.dimension`).
    pub fn numeric_at(&self, index: usize) -> Option<f64> {
        match self {
            DataItem::Number(value) => (index == 0).then_some(*value),
            DataItem::Array(values) => values.get(index).copied(),
            DataItem::Mixed(values) => values.get(index).and_then(Value::as_f64),
            DataItem::Object(named) => match &named.value {
                NumericValue::Number(value) => (index == 0).then_some(*value),
                NumericValue::Array(values) => values.get(index).copied(),
            },
            DataItem::Text(text) => (index == 0).then(|| text.parse().ok()).flatten(),
        }
    }

    /// Dimension `index` as a label, for categorical `visualMap` dimensions.
    pub fn dimension_label(&self, index: usize) -> Option<String> {
        match self {
            DataItem::Array(values) => values.get(index).map(|value| value.to_string()),
            DataItem::Mixed(values) => values.get(index).and_then(|value| match value {
                Value::String(text) => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            }),
            DataItem::Object(named) => match &named.value {
                NumericValue::Array(values) => values.get(index).map(|value| value.to_string()),
                NumericValue::Number(_) => None,
            },
            _ => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            DataItem::Object(named) => named.name.as_deref(),
            _ => None,
        }
    }

    /// Per-item `itemStyle.color`, when the item is the object form.
    pub fn color(&self) -> Option<String> {
        match self {
            DataItem::Object(named) => named
                .item_style
                .as_ref()
                .and_then(|style| style.color.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MarkLineItem {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(rename = "yAxis", default)]
    pub y_axis: Option<f64>,
    #[serde(rename = "xAxis", default)]
    pub x_axis: Option<f64>,
    #[serde(default)]
    pub coord: Option<Vec<f64>>,
    /// Start/end symbols (`symbol: 'none'`); not painted in a static snapshot.
    #[serde(default)]
    pub symbol: Option<Value>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<Label>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum MarkLineEntry {
    Object(Box<MarkLineItem>),
    Pair(Vec<f64>),
    /// Two endpoint objects: `[{ coord: [...] }, { coord: [...] }]`
    /// (`MarkLineView` reads a `[from, to]` pair).
    Between(Vec<MarkLineItem>),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MarkLine {
    #[serde(default)]
    pub silent: Option<bool>,
    /// Accepted and ignored in a static snapshot.
    #[serde(default)]
    pub animation: Option<bool>,
    /// Accepted and ignored in a static snapshot (D8).
    #[serde(default)]
    pub tooltip: Option<Value>,
    /// `symbol` may be a single name or a `[start, end]` pair (the deck uses
    /// `["none", "none"]`); mark-line symbols are not painted yet.
    #[serde(default)]
    pub symbol: Option<Value>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(default)]
    pub label: Option<Label>,
    #[serde(default)]
    pub data: Vec<MarkLineEntry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Series {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "type", default)]
    pub series_type: Option<String>,
    #[serde(default)]
    pub data: Vec<Option<DataItem>>,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(rename = "symbolSize", default)]
    pub symbol_size: Option<SymbolSize>,
    #[serde(rename = "showSymbol", default)]
    pub show_symbol: Option<bool>,
    #[serde(rename = "connectNulls", default)]
    pub connect_nulls: Option<bool>,
    #[serde(default)]
    pub smooth: Option<Smooth>,
    #[serde(rename = "lineStyle", default)]
    pub line_style: Option<LineStyle>,
    #[serde(rename = "areaStyle", default)]
    pub area_style: Option<AreaStyle>,
    #[serde(rename = "itemStyle", default)]
    pub item_style: Option<ItemStyle>,
    #[serde(default)]
    pub label: Option<Label>,
    #[serde(rename = "labelLine", default)]
    pub label_line: Option<LabelLine>,
    #[serde(rename = "barWidth", default)]
    pub bar_width: Option<Length>,
    #[serde(rename = "barGap", default)]
    pub bar_gap: Option<Value>,
    /// Gap between bar groups, as a number of pixels or a percentage of the
    /// category band (`layout/barGrid.ts#makeColumnLayout`).
    #[serde(rename = "barCategoryGap", default)]
    pub bar_category_gap: Option<Length>,
    /// Paint order; lower values paint first (`SeriesModel.defaultOption.z = 2`).
    #[serde(default)]
    pub z: Option<f64>,
    #[serde(rename = "barMaxWidth", default)]
    pub bar_max_width: Option<Length>,
    #[serde(rename = "barMinWidth", default)]
    pub bar_min_width: Option<Length>,
    #[serde(default)]
    pub stack: Option<String>,
    /// Pie centre as `[x, y]` lengths (`chart/pie/PieSeries.ts`, default
    /// `['50%', '50%']`).
    #[serde(default)]
    pub center: Option<[Length; 2]>,
    /// Pie radius; a single value means `[0, value]`
    /// (`chart/pie/pieLayout.ts` → `util/layout.ts#getCircleLayout`).
    #[serde(default)]
    pub radius: Option<Radius>,
    #[serde(rename = "startAngle", default)]
    pub start_angle: Option<f64>,
    /// Pie end angle: a number in degrees or `"auto"` (default).
    #[serde(rename = "endAngle", default)]
    pub end_angle: Option<Value>,
    #[serde(default)]
    pub clockwise: Option<bool>,
    #[serde(rename = "minAngle", default)]
    pub min_angle: Option<f64>,
    #[serde(default)]
    pub pad_angle: Option<f64>,
    #[serde(rename = "roseType", default)]
    pub rose_type: Option<String>,
    #[serde(rename = "avoidLabelOverlap", default)]
    pub avoid_label_overlap: Option<bool>,
    #[serde(rename = "minShowLabelAngle", default)]
    pub min_show_label_angle: Option<f64>,
    #[serde(rename = "percentPrecision", default)]
    pub percent_precision: Option<f64>,
    #[serde(rename = "stillShowZeroSum", default)]
    pub still_show_zero_sum: Option<bool>,
    /// `colorBy: 'data'` (the pie default) colors each data item from the
    /// palette; `'series'` uses one series color.
    #[serde(rename = "colorBy", default)]
    pub color_by: Option<String>,
    /// Sunburst child order (`'desc'` default, `'asc'`, or `null`);
    /// `chart/sunburst/sunburstLayout.ts#sort`.
    #[serde(default)]
    pub sort: Option<Value>,
    /// Sunburst per-level rings (`chart/sunburst/SunburstSeries.ts`).
    #[serde(default)]
    pub levels: Option<Value>,
    /// Gauge minimum (`chart/gauge/GaugeSeries.ts`, default 0).
    #[serde(default)]
    pub min: Option<f64>,
    /// Gauge maximum (default 100).
    #[serde(default)]
    pub max: Option<f64>,
    /// Gauge split count (default 10).
    #[serde(rename = "splitNumber", default)]
    pub split_number: Option<f64>,
    #[serde(rename = "axisLine", default)]
    pub gauge_axis_line: Option<GaugeAxisLine>,
    #[serde(default)]
    pub progress: Option<GaugeProgress>,
    #[serde(rename = "splitLine", default)]
    pub gauge_split_line: Option<GaugeSplitLine>,
    #[serde(rename = "axisTick", default)]
    pub gauge_axis_tick: Option<GaugeAxisTick>,
    #[serde(rename = "axisLabel", default)]
    pub gauge_axis_label: Option<GaugeAxisLabel>,
    #[serde(default)]
    pub pointer: Option<GaugePointer>,
    #[serde(default)]
    pub anchor: Option<GaugeAnchor>,
    #[serde(rename = "title", default)]
    pub gauge_title: Option<GaugeTitle>,
    #[serde(rename = "detail", default)]
    pub gauge_detail: Option<GaugeDetail>,
    #[serde(rename = "markLine", default)]
    pub mark_line: Option<MarkLine>,
    /// `emphasis` only changes interactive states; a static snapshot ignores
    /// it. The key is admitted so it does not surface as an unknown option.
    #[serde(default)]
    pub emphasis: Option<Value>,
    #[serde(rename = "coordinateSystem", default)]
    pub coordinate_system: Option<String>,
    /// Cartesian axis this series uses (`series.xAxisIndex`, default 0).
    #[serde(rename = "xAxisIndex", default)]
    pub x_axis_index: Option<usize>,
    /// Cartesian axis this series uses (`series.yAxisIndex`, default 0).
    #[serde(rename = "yAxisIndex", default)]
    pub y_axis_index: Option<usize>,
    /// Axis id this series uses (`series.xAxisId`); matrix grids bind their
    /// axes by id because one option can carry dozens of grids.
    #[serde(rename = "xAxisId", default)]
    pub x_axis_id: Option<String>,
    /// Axis id this series uses (`series.yAxisId`).
    #[serde(rename = "yAxisId", default)]
    pub y_axis_id: Option<String>,
    /// Parallel component this series uses (`series.parallelIndex`, default 0).
    #[serde(rename = "parallelIndex", default)]
    pub parallel_index: Option<usize>,
    /// Radar component index (`RadarSeries.defaultOption.radarIndex = 0`).
    #[serde(rename = "radarIndex", default)]
    pub radar_index: Option<f64>,
    /// `dataset` dimension mapping (`Series.encode`). String names resolve
    /// against the dataset dimensions; numeric values are dimension indices.
    #[serde(default)]
    pub encode: Option<Encode>,
    /// How a series consumes a `dataset` (`'column'` default, or `'row'`).
    #[serde(rename = "seriesLayoutBy", default)]
    pub series_layout_by: Option<String>,
    /// Values used by `visualMap` when the series data comes from a dataset
    /// and the visual dimension is not one of the plotted coordinates.
    /// Filled by `echan-core`; not part of the input contract.
    #[serde(skip)]
    pub visual_values: Vec<Option<f64>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Series {
    pub fn kind(&self) -> &str {
        self.series_type.as_deref().unwrap_or("")
    }
}

/// `series` accepts a single object or an array (`SeriesModel`); ECharts
/// normalizes both to an array.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum SeriesOption {
    One(Box<Series>),
    Many(Vec<Series>),
}

fn one_or_many_series<'de, D>(deserializer: D) -> Result<Vec<Series>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match SeriesOption::deserialize(deserializer)? {
        SeriesOption::One(series) => vec![*series],
        SeriesOption::Many(series) => series,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct VisualMapRange {
    /// One colour or a colour ramp; ECharts accepts both.
    #[serde(default)]
    pub color: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Continuous `visualMap` component (`component/visualMap/ContinuousModel.ts`).
///
/// Only the continuous form is admitted; the piecewise form is diagnosed by
/// `echan-core`. Fields not painted by the static snapshot (hover link,
/// `realtime`, `selected`) stay in `extra` and are reported as unknown.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VisualMap {
    /// `continuous` (default) or `piecewise`
    /// (`component/visualMap/PiecewiseModel.ts`).
    #[serde(rename = "type", default)]
    pub map_type: Option<String>,
    /// Piecewise categories (`PiecewiseModel.ts`): one piece per entry, in
    /// `inRange.color` order.
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    /// Explicit piece definitions; only the category form is painted.
    #[serde(default)]
    pub pieces: Option<Vec<Value>>,
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// `vertical` (default) or `horizontal`.
    #[serde(default)]
    pub orient: Option<String>,
    #[serde(default)]
    pub left: Option<Position>,
    #[serde(default)]
    pub right: Option<Position>,
    #[serde(default)]
    pub top: Option<Position>,
    #[serde(default)]
    pub bottom: Option<Position>,
    #[serde(default)]
    pub width: Option<Length>,
    #[serde(default)]
    pub height: Option<Length>,
    #[serde(rename = "itemWidth", default)]
    pub item_width: Option<f64>,
    #[serde(rename = "itemHeight", default)]
    pub item_height: Option<f64>,
    #[serde(rename = "textGap", default)]
    pub text_gap: Option<f64>,
    #[serde(default)]
    pub precision: Option<f64>,
    /// Number or CSS-style array (`util/format.ts#normalizeCssArray`).
    #[serde(default)]
    pub padding: Option<Value>,
    #[serde(default)]
    pub calculable: Option<bool>,
    #[serde(rename = "inRange", default)]
    pub in_range: Option<VisualMapRange>,
    #[serde(rename = "outOfRange", default)]
    pub out_of_range: Option<VisualMapRange>,
    #[serde(rename = "handleSize", default)]
    pub handle_size: Option<Length>,
    #[serde(rename = "handleIcon", default)]
    pub handle_icon: Option<String>,
    #[serde(rename = "handleStyle", default)]
    pub handle_style: Option<ItemStyle>,
    /// End labels; ECharts maps `[high, low]` (`ContinuousView.ts`).
    #[serde(default)]
    pub text: Option<Vec<String>>,
    #[serde(rename = "textStyle", default)]
    pub text_style: Option<TextStyle>,
    /// Data dimension used for the colour mapping
    /// (`component/visualMap/visualEncoding.ts`).
    #[serde(default)]
    pub dimension: Option<f64>,
    #[serde(rename = "seriesIndex", default)]
    pub series_index: Option<Value>,
    #[serde(default)]
    pub inverse: Option<bool>,
    #[serde(rename = "backgroundColor", default)]
    pub background_color: Option<String>,
    #[serde(rename = "borderColor", default)]
    pub border_color: Option<String>,
    #[serde(rename = "borderWidth", default)]
    pub border_width: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum VisualMapOption {
    One(Box<VisualMap>),
    Many(Vec<VisualMap>),
}

impl VisualMapOption {
    /// First component of the option; `None` for an empty `visualMap` array.
    pub fn primary(&self) -> Option<&VisualMap> {
        match self {
            VisualMapOption::One(map) => Some(map),
            VisualMapOption::Many(maps) => maps.first(),
        }
    }
}

/// `Series.encode`: maps dataset dimensions onto the series' coordinates.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Encode {
    #[serde(default)]
    pub x: Option<Value>,
    #[serde(default)]
    pub y: Option<Value>,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub name: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Inline `dataset` component (`component/dataset/DatasetModel.ts`).
///
/// Only an inline `source` is admitted; URLs and transforms stay in `extra`
/// and are diagnosed by `echan-core`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Dataset {
    #[serde(default)]
    pub source: Option<Value>,
    /// Dimension names; overrides the source header when present.
    #[serde(default)]
    pub dimensions: Option<Vec<Value>>,
    /// Whether the first source row names the dimensions. `None` uses
    /// ECharts' auto-detection.
    #[serde(rename = "sourceHeader", default)]
    pub source_header: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum DatasetOption {
    One(Box<Dataset>),
    Many(Vec<Dataset>),
}

impl DatasetOption {
    pub fn primary(&self) -> Option<&Dataset> {
        match self {
            DatasetOption::One(dataset) => Some(dataset),
            DatasetOption::Many(datasets) => datasets.first(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EChartsOption {
    #[serde(rename = "backgroundColor", default)]
    pub background_color: Option<ColorValue>,
    #[serde(default)]
    pub title: Option<TitleOption>,
    #[serde(default)]
    pub legend: Option<LegendOption>,
    #[serde(default)]
    pub grid: Option<GridOption>,
    #[serde(rename = "xAxis", default)]
    pub x_axis: Option<AxisOption>,
    #[serde(rename = "yAxis", default)]
    pub y_axis: Option<AxisOption>,
    #[serde(default)]
    pub matrix: Option<Matrix>,
    #[serde(default)]
    pub polar: Option<Polar>,
    #[serde(default)]
    pub radar: Option<RadarOption>,
    #[serde(rename = "angleAxis", default)]
    pub angle_axis: Option<AxisOption>,
    #[serde(rename = "radiusAxis", default)]
    pub radius_axis: Option<AxisOption>,
    #[serde(default)]
    pub color: Option<Vec<String>>,
    #[serde(rename = "textStyle", default)]
    pub text_style: Option<TextStyle>,
    /// Accepted and ignored in P0 (D8); a static snapshot is P2.
    #[serde(default)]
    pub tooltip: Option<Value>,
    #[serde(rename = "visualMap", default)]
    pub visual_map: Option<VisualMapOption>,
    /// `dataZoom` interaction. A static snapshot paints the full extent, so
    /// the option is accepted and ignored (`README.md` §8).
    #[serde(rename = "dataZoom", default)]
    pub data_zoom: Option<Value>,
    #[serde(default)]
    pub dataset: Option<DatasetOption>,
    /// Interactive animation; a static snapshot paints the final frame.
    #[serde(default)]
    pub animation: Option<bool>,
    /// Interactive brush selection (`component/brush/BrushModel.ts`). A static
    /// snapshot ignores the selection and the toolbox buttons the brush
    /// preprocessor injects (`component/brush/preprocessor.ts`).
    #[serde(default)]
    pub brush: Option<Value>,
    #[serde(default, deserialize_with = "one_or_many_series")]
    pub series: Vec<Series>,
    #[serde(default)]
    pub parallel: Option<Parallel>,
    #[serde(rename = "parallelAxis", default)]
    pub parallel_axis: Option<AxisOption>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `parallel` component (`component/parallel/ParallelModel.ts`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Parallel {
    #[serde(default)]
    pub left: Option<Position>,
    #[serde(default)]
    pub right: Option<Position>,
    #[serde(default)]
    pub top: Option<Position>,
    #[serde(default)]
    pub bottom: Option<Position>,
    #[serde(default)]
    pub width: Option<Length>,
    #[serde(default)]
    pub height: Option<Length>,
    /// Defaults merged into every `parallelAxis` entry
    /// (`component/parallel/ParallelModel.ts`).
    #[serde(rename = "parallelAxisDefault", default)]
    pub parallel_axis_default: Option<Axis>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl EChartsOption {
    /// Every grid, or an empty slice when the option has none.
    pub fn grids(&self) -> &[Grid] {
        self.grid.as_ref().map(GridOption::grids).unwrap_or(&[])
    }

    /// Every `xAxis` entry (a single object is one entry).
    pub fn x_axes(&self) -> &[Axis] {
        match self.x_axis.as_ref() {
            Some(AxisOption::One(axis)) => std::slice::from_ref(axis),
            Some(AxisOption::Many(axes)) => axes,
            None => &[],
        }
    }

    /// Every `yAxis` entry.
    pub fn y_axes(&self) -> &[Axis] {
        match self.y_axis.as_ref() {
            Some(AxisOption::One(axis)) => std::slice::from_ref(axis),
            Some(AxisOption::Many(axes)) => axes,
            None => &[],
        }
    }

    pub fn x_axis(&self) -> Option<&Axis> {
        self.x_axis.as_ref().map(AxisOption::primary)
    }

    /// Every `parallelAxis` entry.
    pub fn parallel_axes(&self) -> &[Axis] {
        match self.parallel_axis.as_ref() {
            Some(AxisOption::One(axis)) => std::slice::from_ref(axis),
            Some(AxisOption::Many(axes)) => axes,
            None => &[],
        }
    }

    pub fn y_axis(&self) -> Option<&Axis> {
        self.y_axis.as_ref().map(AxisOption::primary)
    }

    pub fn angle_axis(&self) -> Option<&Axis> {
        self.angle_axis.as_ref().map(AxisOption::primary)
    }

    pub fn radius_axis(&self) -> Option<&Axis> {
        self.radius_axis.as_ref().map(AxisOption::primary)
    }
}

/// Serializable diagnostic shape used by `capabilities --json` and the CLI.
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticJson {
    pub code: String,
    pub severity: String,
    pub path: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}
