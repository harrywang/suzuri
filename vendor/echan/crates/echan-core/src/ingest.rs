// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Strict JSON ingestion and validation.
//!
//! Order of operations matters:
//! 1. strict JSON parse (no comments, no trailing commas);
//! 2. raw scan for JavaScript formatters and oversized strings;
//! 3. typed deserialization;
//! 4. unknown-key and admission diagnostics;
//! 5. resource caps and cooperative cancellation.

use std::collections::BTreeMap;

use echan_model::{
    Axis, AxisOption, AxisType, Dataset, DatasetOption, Diagnostic, EChartsOption, LegendOption,
    OperationControl, Phase, ResourceLimits, Severity, TitleOption,
};
use serde_json::Value;

/// Result of a successful ingestion: the typed option plus non-fatal diagnostics.
#[derive(Debug, Clone)]
pub struct ParsedOption {
    pub option: EChartsOption,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parse and validate an ECharts option document.
///
/// Fatal problems (invalid JSON, wrong root shape, resource-limit violations,
/// cancellation) are returned as `Err`. Everything else is a diagnostic in
/// `Ok`, because a chart with a rejected formatter still renders its supported
/// subset (D5).
pub fn parse_option(
    text: &str,
    limits: &ResourceLimits,
    control: &OperationControl,
) -> Result<ParsedOption, Diagnostic> {
    check_operation(control)?;

    let raw: Value = serde_json::from_str(text).map_err(|error| {
        Diagnostic::new(
            "invalid-json",
            Severity::Error,
            "$",
            format!(
                "input is not strict JSON (line {}, column {}): {error}",
                error.line(),
                error.column()
            ),
        )
    })?;

    if !raw.is_object() {
        return Err(Diagnostic::new(
            "invalid-option",
            Severity::Error,
            "$",
            "the option document must be a JSON object",
        ));
    }

    let mut diagnostics = Vec::new();
    scan_raw(&raw, "$", limits.max_string_len, &mut diagnostics)?;

    let mut option: EChartsOption = serde_json::from_value(raw).map_err(|error| {
        Diagnostic::new(
            "invalid-option",
            Severity::Error,
            "$",
            format!("option does not match the admitted model: {error}"),
        )
    })?;

    resolve_dataset(&mut option, &mut diagnostics);
    collect_unknown(&option, &mut diagnostics);
    validate(&option, limits, control, &mut diagnostics)?;

    Ok(ParsedOption {
        option,
        diagnostics,
    })
}

fn check_operation(control: &OperationControl) -> Result<(), Diagnostic> {
    control.check().map_err(|error| {
        Diagnostic::new(
            "operation-stopped",
            Severity::Error,
            "$",
            match error {
                echan_model::OperationError::Cancelled => "render was cancelled",
                echan_model::OperationError::DeadlineExceeded => "render deadline exceeded",
            },
        )
    })
}

/// Walk the raw document once: reject stringified JavaScript formatters and
/// strings that exceed the configured cap.
fn scan_raw(
    value: &Value,
    path: &str,
    max_string_len: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Diagnostic> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let child_path = format!("{path}.{key}");
                if key == "formatter"
                    && let Value::String(text) = child
                    && looks_like_javascript(text)
                {
                    diagnostics.push(Diagnostic::js_formatter(&child_path));
                }
                scan_raw(child, &child_path, max_string_len, diagnostics)?;
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                scan_raw(
                    child,
                    &format!("{path}[{index}]"),
                    max_string_len,
                    diagnostics,
                )?;
            }
        }
        Value::String(text) if text.len() > max_string_len => {
            return Err(Diagnostic::new(
                "resource-limit",
                Severity::Error,
                path,
                format!(
                    "string is {} bytes, exceeding the {max_string_len}-byte cap",
                    text.len()
                ),
            ));
        }
        _ => {}
    }
    Ok(())
}

fn looks_like_javascript(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("function")
        || trimmed.starts_with("async function")
        || trimmed.contains("=>")
}

/// Resolve an inline `dataset` into series data and category axis data.
///
/// ECharts parses the source into dimensions and rows, then each series maps
/// them with `encode` (`component/dataset/DatasetModel.ts`,
/// `data/helper/transform.ts`). Only inline arrays are admitted; URLs and
/// transforms stay diagnostics.
fn resolve_dataset(option: &mut EChartsOption, diagnostics: &mut Vec<Diagnostic>) {
    let Some(dataset) = option
        .dataset
        .as_ref()
        .and_then(DatasetOption::primary)
        .cloned()
    else {
        return;
    };
    for key in dataset.extra.keys() {
        diagnostics.push(Diagnostic::unsupported(
            format!("$.dataset.{key}"),
            format!("dataset `{key}`"),
            Phase::P2,
        ));
    }
    let Some(source) = dataset.source.as_ref() else {
        diagnostics.push(Diagnostic::warning(
            "$.dataset.source",
            "dataset has no inline `source`; series data is used",
        ));
        return;
    };
    let Some((dimensions, rows)) = parse_dataset_source(source, &dataset, diagnostics) else {
        return;
    };

    let visual_dimension = option
        .visual_map
        .as_ref()
        .and_then(|maps| maps.primary())
        .and_then(|map| map.dimension)
        .map(|dimension| dimension.max(0.0) as usize);
    let x_category = axis_is_category(option.x_axis());
    let y_category = axis_is_category(option.y_axis());

    let mut x_categories: Option<Vec<String>> = None;
    let mut y_categories: Option<Vec<String>> = None;
    for series in &mut option.series {
        let Some(encode) = series.encode.clone() else {
            continue;
        };
        if !series.data.is_empty() {
            continue;
        }
        let x_dim = encode
            .x
            .as_ref()
            .and_then(|value| dataset_dimension(value, &dimensions));
        let y_dim = encode
            .y
            .as_ref()
            .and_then(|value| dataset_dimension(value, &dimensions));
        let value_dim = encode
            .value
            .as_ref()
            .and_then(|value| dataset_dimension(value, &dimensions));
        if x_dim.is_none() && y_dim.is_none() && value_dim.is_none() {
            continue;
        }

        let horizontal = !x_category && y_category;
        let vertical = x_category && !y_category;
        let mut categories: Vec<String> = Vec::new();
        let mut data: Vec<Option<echan_model::DataItem>> = Vec::new();
        for row in &rows {
            let x_value = x_dim.and_then(|dim| row.get(dim)).and_then(dataset_number);
            let y_value = y_dim.and_then(|dim| row.get(dim)).and_then(dataset_number);
            let item = if vertical {
                let Some(x_dim) = x_dim else {
                    data.push(None);
                    continue;
                };
                let name = row.get(x_dim).map(dataset_label).unwrap_or_default();
                let index = category_index(&mut categories, name);
                y_value.map(|value| echan_model::DataItem::Array(vec![index as f64, value]))
            } else if horizontal {
                let Some(y_dim) = y_dim else {
                    data.push(None);
                    continue;
                };
                let name = row.get(y_dim).map(dataset_label).unwrap_or_default();
                let index = category_index(&mut categories, name);
                x_value.map(|value| echan_model::DataItem::Array(vec![value, index as f64]))
            } else if let (Some(x), Some(y)) = (x_value, y_value) {
                Some(echan_model::DataItem::Array(vec![x, y]))
            } else {
                value_dim
                    .and_then(|dim| row.get(dim))
                    .and_then(dataset_number)
                    .map(echan_model::DataItem::Number)
            };
            data.push(item);
            if let Some(dimension) = visual_dimension {
                series
                    .visual_values
                    .push(row.get(dimension).and_then(dataset_number));
            }
        }
        series.data = data;
        if vertical && !categories.is_empty() {
            x_categories.get_or_insert(categories);
        } else if horizontal && !categories.is_empty() {
            y_categories.get_or_insert(categories);
        }
    }

    if let Some(categories) = x_categories {
        set_axis_data(option, true, categories);
    }
    if let Some(categories) = y_categories {
        set_axis_data(option, false, categories);
    }
}

fn parse_dataset_source(
    source: &Value,
    dataset: &Dataset,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(Vec<String>, Vec<Vec<Value>>)> {
    let Value::Array(items) = source else {
        diagnostics.push(Diagnostic::unsupported(
            "$.dataset.source",
            "non-array dataset source",
            Phase::P2,
        ));
        return None;
    };

    // Array of objects: the union of keys defines the dimensions.
    if items.iter().all(Value::is_object) {
        let mut dimensions: Vec<String> = Vec::new();
        for item in items {
            if let Value::Object(map) = item {
                for key in map.keys() {
                    if !dimensions.iter().any(|dimension| dimension == key) {
                        dimensions.push(key.clone());
                    }
                }
            }
        }
        let rows = items
            .iter()
            .map(|item| {
                let map = item.as_object().expect("checked above");
                dimensions
                    .iter()
                    .map(|dimension| map.get(dimension).cloned().unwrap_or(Value::Null))
                    .collect()
            })
            .collect();
        return Some((dimensions, rows));
    }

    let mut rows: Vec<Vec<Value>> = items
        .iter()
        .map(|row| match row {
            Value::Array(cells) => cells.clone(),
            other => vec![other.clone()],
        })
        .collect();
    let header = dataset.source_header.unwrap_or_else(|| {
        rows.first()
            .is_some_and(|row| !row.is_empty() && row.iter().all(Value::is_string))
    });
    let header_row = if header && !rows.is_empty() {
        rows.remove(0)
    } else {
        Vec::new()
    };
    let mut dimensions: Vec<String> = dataset
        .dimensions
        .as_ref()
        .map(|dimensions| dimensions.iter().map(dataset_label).collect())
        .unwrap_or_else(|| {
            if header_row.is_empty() {
                let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                (0..width).map(|index| format!("dim{index}")).collect()
            } else {
                header_row.iter().map(dataset_label).collect()
            }
        });
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    while dimensions.len() < width {
        dimensions.push(format!("dim{}", dimensions.len()));
    }
    Some((dimensions, rows))
}

fn dataset_dimension(value: &Value, dimensions: &[String]) -> Option<usize> {
    match value {
        Value::Number(number) => number.as_u64().map(|index| index as usize),
        Value::String(name) => dimensions.iter().position(|dimension| dimension == name),
        Value::Array(items) => items
            .first()
            .and_then(|item| dataset_dimension(item, dimensions)),
        _ => None,
    }
}

fn dataset_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse::<f64>().ok()))
}

fn dataset_label(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn category_index(categories: &mut Vec<String>, name: String) -> usize {
    if let Some(index) = categories.iter().position(|category| *category == name) {
        return index;
    }
    categories.push(name);
    categories.len() - 1
}

fn set_axis_data(option: &mut EChartsOption, is_x: bool, categories: Vec<String>) {
    let axis = if is_x {
        option.x_axis.as_mut()
    } else {
        option.y_axis.as_mut()
    };
    let Some(axis) = axis else { return };
    let axis = match axis {
        AxisOption::One(axis) => axis.as_mut(),
        AxisOption::Many(axes) => match axes.first_mut() {
            Some(axis) => axis,
            None => return,
        },
    };
    if axis.data.is_empty() {
        axis.data = categories.into_iter().map(Value::String).collect();
    }
}

fn collect_unknown(option: &EChartsOption, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&option.extra, "$", diagnostics);
    if let Some(style) = &option.text_style {
        collect_text_style(style, "$.textStyle", diagnostics);
    }
    if let Some(title) = &option.title {
        match title {
            TitleOption::One(title) => collect_title(title, "$.title", diagnostics),
            TitleOption::Many(titles) => {
                diagnostics.push(Diagnostic::unsupported(
                    "$.title",
                    "multiple title components",
                    Phase::P1,
                ));
                if let Some(title) = titles.first() {
                    collect_title(title, "$.title[0]", diagnostics);
                }
            }
        }
    }
    if let Some(legend) = &option.legend {
        match legend {
            LegendOption::One(legend) => collect_legend(legend, "$.legend", diagnostics),
            LegendOption::Many(legends) => {
                for (index, legend) in legends.iter().enumerate() {
                    collect_legend(legend, &format!("$.legend[{index}]"), diagnostics);
                }
            }
        }
    }
    if let Some(visual_map) = &option.visual_map {
        match visual_map {
            echan_model::VisualMapOption::One(map) => {
                collect_visual_map(map, "$.visualMap", diagnostics);
            }
            echan_model::VisualMapOption::Many(maps) => {
                if maps.len() > 1 {
                    diagnostics.push(Diagnostic::unsupported(
                        "$.visualMap",
                        "multiple visualMap components",
                        Phase::P1,
                    ));
                }
                if let Some(map) = maps.first() {
                    collect_visual_map(map, "$.visualMap[0]", diagnostics);
                }
            }
        }
    }
    if let Some(dataset) = &option.dataset {
        match dataset {
            DatasetOption::One(dataset) => {
                unknown_keys(&dataset.extra, "$.dataset", diagnostics);
            }
            DatasetOption::Many(datasets) => {
                if datasets.len() > 1 {
                    diagnostics.push(Diagnostic::unsupported(
                        "$.dataset",
                        "multiple dataset components",
                        Phase::P2,
                    ));
                }
                if let Some(dataset) = datasets.first() {
                    unknown_keys(&dataset.extra, "$.dataset[0]", diagnostics);
                }
            }
        }
    }
    if let Some(grid_option) = &option.grid {
        let grids = grid_option.grids();
        for (index, grid) in grids.iter().enumerate() {
            let base = if grids.len() > 1 {
                format!("$.grid[{index}]")
            } else {
                "$.grid".to_string()
            };
            unknown_keys(&grid.extra, &base, diagnostics);
            if let Some(color) = &grid.background_color
                && let echan_model::ColorValue::Object { extra, .. } = color
            {
                unknown_keys(extra, &format!("{base}.backgroundColor"), diagnostics);
            }
        }
    }
    if let Some(matrix) = &option.matrix {
        collect_matrix(matrix, "$.matrix", diagnostics);
    }
    if option.data_zoom.is_some() {
        diagnostics.push(Diagnostic::unsupported(
            "$.dataZoom",
            "interactive dataZoom (a static snapshot paints the full extent)",
            Phase::P1,
        ));
    }
    if let Some(polar) = &option.polar {
        unknown_keys(&polar.extra, "$.polar", diagnostics);
    }
    if let Some(radar) = &option.radar {
        let radars = radar.all();
        for (index, radar) in radars.iter().enumerate() {
            let base = if radars.len() > 1 {
                format!("$.radar[{index}]")
            } else {
                "$.radar".to_string()
            };
            collect_radar(radar, &base, diagnostics);
        }
    }
    if let Some(axis) = &option.x_axis {
        collect_axis_option(axis, "$.xAxis", diagnostics);
    }
    if let Some(axis) = &option.y_axis {
        collect_axis_option(axis, "$.yAxis", diagnostics);
    }
    if let Some(axis) = &option.angle_axis {
        collect_axis_option(axis, "$.angleAxis", diagnostics);
    }
    if let Some(axis) = &option.radius_axis {
        collect_axis_option(axis, "$.radiusAxis", diagnostics);
    }
    if let Some(parallel) = &option.parallel {
        unknown_keys(&parallel.extra, "$.parallel", diagnostics);
        if let Some(default) = &parallel.parallel_axis_default {
            collect_axis(default, "$.parallel.parallelAxisDefault", diagnostics);
        }
    }
    for (index, axis) in option.parallel_axes().iter().enumerate() {
        collect_axis(axis, &format!("$.parallelAxis[{index}]"), diagnostics);
    }
    for (index, series) in option.series.iter().enumerate() {
        collect_series(series, &format!("$.series[{index}]"), diagnostics);
    }
}

fn unknown_keys(map: &BTreeMap<String, Value>, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    for key in map.keys() {
        diagnostics.push(Diagnostic::new(
            "unknown-key",
            Severity::Warning,
            format!("{base}.{key}"),
            format!("unknown option key `{key}`"),
        ));
    }
}

fn collect_text_style(
    style: &echan_model::TextStyle,
    base: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    unknown_keys(&style.extra, base, diagnostics);
}

fn collect_title(title: &echan_model::Title, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&title.extra, base, diagnostics);
    if let Some(style) = &title.text_style {
        collect_text_style(style, &format!("{base}.textStyle"), diagnostics);
    }
    if let Some(style) = &title.subtext_style {
        collect_text_style(style, &format!("{base}.subtextStyle"), diagnostics);
    }
}

fn collect_legend(legend: &echan_model::Legend, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&legend.extra, base, diagnostics);
    if let Some(style) = &legend.text_style {
        collect_text_style(style, &format!("{base}.textStyle"), diagnostics);
    }
    if let Some(style) = &legend.item_style {
        unknown_keys(&style.extra, &format!("{base}.itemStyle"), diagnostics);
    }
}

fn collect_named_data(
    named: &echan_model::NamedData,
    base: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    unknown_keys(&named.extra, base, diagnostics);
    if let Some(style) = &named.line_style {
        unknown_keys(&style.extra, &format!("{base}.lineStyle"), diagnostics);
    }
    if let Some(style) = &named.area_style {
        unknown_keys(&style.extra, &format!("{base}.areaStyle"), diagnostics);
    }
    if let Some(style) = &named.item_style {
        unknown_keys(&style.extra, &format!("{base}.itemStyle"), diagnostics);
    }
    if let Some(label) = &named.label {
        unknown_keys(&label.extra, &format!("{base}.label"), diagnostics);
        if let Some(formatter) = &label.formatter
            && let Err(error) = crate::parse_formatter(formatter)
        {
            diagnostics.push(Diagnostic::new(
                "invalid-formatter",
                Severity::Warning,
                format!("{base}.label.formatter"),
                format!("{error}; default formatting is used"),
            ));
        }
    }
    for (index, child) in named.children.iter().enumerate() {
        collect_named_data(child, &format!("{base}.children[{index}]"), diagnostics);
    }
}

fn collect_visual_map(map: &echan_model::VisualMap, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&map.extra, base, diagnostics);
    for (name, range) in [
        ("inRange", map.in_range.as_ref()),
        ("outOfRange", map.out_of_range.as_ref()),
    ] {
        if let Some(range) = range {
            unknown_keys(&range.extra, &format!("{base}.{name}"), diagnostics);
            if let Some(color) = &range.color
                && !matches!(color, Value::String(_) | Value::Array(_))
            {
                diagnostics.push(Diagnostic::warning(
                    format!("{base}.{name}.color"),
                    "gradient colour objects are accepted but not rendered; the series colour is used",
                ));
            }
        }
    }
    if let Some(kind) = map.map_type.as_deref()
        && kind != "continuous"
        && kind != "piecewise"
    {
        diagnostics.push(Diagnostic::warning(
            format!("{base}.type"),
            format!("unknown visualMap type `{kind}`; `continuous` is assumed"),
        ));
    }
    if map.pieces.as_ref().is_some_and(|pieces| !pieces.is_empty()) {
        diagnostics.push(Diagnostic::unsupported(
            format!("{base}.pieces"),
            "piecewise visualMap `pieces` (only `categories` is painted)",
            Phase::P2,
        ));
    }
    if let Some(style) = &map.handle_style {
        unknown_keys(&style.extra, &format!("{base}.handleStyle"), diagnostics);
    }
    if let Some(style) = &map.text_style {
        collect_text_style(style, &format!("{base}.textStyle"), diagnostics);
    }
    // Accepted keys that the static snapshot does not paint. Report them so a
    // user can tell an unimplemented option from a typo.
    for (name, present) in [
        ("inverse", map.inverse.is_some()),
        ("handleIcon", map.handle_icon.is_some()),
        ("handleStyle", map.handle_style.is_some()),
        ("backgroundColor", map.background_color.is_some()),
        ("borderColor", map.border_color.is_some()),
        ("borderWidth", map.border_width.is_some()),
        ("width", map.width.is_some()),
        ("height", map.height.is_some()),
    ] {
        if present {
            diagnostics.push(Diagnostic::warning(
                format!("{base}.{name}"),
                format!("`{name}` is accepted but not rendered in the static snapshot"),
            ));
        }
    }
}

fn collect_radar(radar: &echan_model::Radar, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&radar.extra, base, diagnostics);
    for (index, indicator) in radar.indicator.iter().enumerate() {
        unknown_keys(
            &indicator.extra,
            &format!("{base}.indicator[{index}]"),
            diagnostics,
        );
    }
    if let Some(name) = &radar.axis_name {
        unknown_keys(&name.extra, &format!("{base}.axisName"), diagnostics);
    }
    if let Some(line) = &radar.axis_line {
        unknown_keys(&line.extra, &format!("{base}.axisLine"), diagnostics);
        if let Some(style) = &line.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.axisLine.lineStyle"),
                diagnostics,
            );
        }
    }
    if let Some(tick) = &radar.axis_tick {
        unknown_keys(&tick.extra, &format!("{base}.axisTick"), diagnostics);
        if let Some(style) = &tick.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.axisTick.lineStyle"),
                diagnostics,
            );
        }
    }
    if let Some(label) = &radar.axis_label {
        unknown_keys(&label.extra, &format!("{base}.axisLabel"), diagnostics);
    }
    if let Some(split) = &radar.split_line {
        unknown_keys(&split.extra, &format!("{base}.splitLine"), diagnostics);
        if let Some(style) = &split.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.splitLine.lineStyle"),
                diagnostics,
            );
        }
    }
    if let Some(area) = &radar.split_area {
        unknown_keys(&area.extra, &format!("{base}.splitArea"), diagnostics);
        if let Some(style) = &area.area_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.splitArea.areaStyle"),
                diagnostics,
            );
        }
    }
}

fn collect_axis_option(axis: &AxisOption, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    match axis {
        AxisOption::One(axis) => collect_axis(axis, base, diagnostics),
        AxisOption::Many(axes) => {
            for (index, axis) in axes.iter().enumerate() {
                collect_axis(axis, &format!("{base}[{index}]"), diagnostics);
            }
        }
    }
}

fn collect_axis(axis: &Axis, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&axis.extra, base, diagnostics);
    if let Some(style) = &axis.name_text_style {
        collect_text_style(style, &format!("{base}.nameTextStyle"), diagnostics);
    }
    if let Some(label) = &axis.axis_label {
        unknown_keys(&label.extra, &format!("{base}.axisLabel"), diagnostics);
        if let Some(formatter) = &label.formatter
            && let Err(error) = crate::parse_formatter(formatter)
        {
            diagnostics.push(Diagnostic::new(
                "invalid-formatter",
                Severity::Warning,
                format!("{base}.axisLabel.formatter"),
                format!("{error}; default formatting is used"),
            ));
        }
    }
    if let Some(line) = &axis.axis_line {
        unknown_keys(&line.extra, &format!("{base}.axisLine"), diagnostics);
        if let Some(style) = &line.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.axisLine.lineStyle"),
                diagnostics,
            );
        }
    }
    if let Some(tick) = &axis.axis_tick {
        unknown_keys(&tick.extra, &format!("{base}.axisTick"), diagnostics);
        if let Some(style) = &tick.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.axisTick.lineStyle"),
                diagnostics,
            );
        }
    }
    if let Some(split) = &axis.split_line {
        unknown_keys(&split.extra, &format!("{base}.splitLine"), diagnostics);
        if let Some(style) = &split.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.splitLine.lineStyle"),
                diagnostics,
            );
        }
    }
    if let Some(area) = &axis.split_area {
        unknown_keys(&area.extra, &format!("{base}.splitArea"), diagnostics);
        if let Some(style) = &area.area_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.splitArea.areaStyle"),
                diagnostics,
            );
        }
    }
    if let Some(minor) = &axis.minor_tick {
        unknown_keys(&minor.extra, &format!("{base}.minorTick"), diagnostics);
        if let Some(style) = &minor.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.minorTick.lineStyle"),
                diagnostics,
            );
        }
    }
}

fn collect_matrix(matrix: &echan_model::Matrix, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&matrix.extra, base, diagnostics);
    for (name, dimension) in [("x", matrix.x.as_ref()), ("y", matrix.y.as_ref())] {
        let Some(dimension) = dimension else { continue };
        let dimension_base = format!("{base}.{name}");
        unknown_keys(&dimension.extra, &dimension_base, diagnostics);
        collect_matrix_label(
            dimension.label.as_ref(),
            &format!("{dimension_base}.label"),
            diagnostics,
        );
        if let Some(levels) = &dimension.levels {
            for (index, level) in levels.iter().enumerate() {
                if let Some(level) = level {
                    unknown_keys(
                        &level.extra,
                        &format!("{dimension_base}.levels[{index}]"),
                        diagnostics,
                    );
                }
            }
        }
        collect_matrix_dimension_cells(
            &dimension.data,
            &format!("{dimension_base}.data"),
            diagnostics,
        );
    }
    for (name, body) in [
        ("body", matrix.body.as_ref()),
        ("corner", matrix.corner.as_ref()),
    ] {
        let Some(body) = body else { continue };
        let body_base = format!("{base}.{name}");
        unknown_keys(&body.extra, &body_base, diagnostics);
        collect_matrix_label(
            body.label.as_ref(),
            &format!("{body_base}.label"),
            diagnostics,
        );
        for (index, cell) in body.data.iter().enumerate() {
            let cell_base = format!("{body_base}.data[{index}]");
            unknown_keys(&cell.extra, &cell_base, diagnostics);
            collect_matrix_label(
                cell.label.as_ref(),
                &format!("{cell_base}.label"),
                diagnostics,
            );
        }
    }
}

fn collect_matrix_dimension_cells(
    cells: &[echan_model::MatrixDimensionCell],
    base: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (index, cell) in cells.iter().enumerate() {
        let Some(object) = cell.object() else {
            continue;
        };
        let cell_base = format!("{base}[{index}]");
        unknown_keys(&object.extra, &cell_base, diagnostics);
        collect_matrix_label(
            object.label.as_ref(),
            &format!("{cell_base}.label"),
            diagnostics,
        );
        if !object.children.is_empty() {
            diagnostics.push(Diagnostic::unsupported(
                format!("{cell_base}.children"),
                "matrix dimension trees",
                Phase::P2,
            ));
        }
    }
}

fn collect_matrix_label(
    label: Option<&echan_model::MatrixLabel>,
    base: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(label) = label {
        unknown_keys(&label.extra, base, diagnostics);
    }
}

fn collect_series(series: &echan_model::Series, base: &str, diagnostics: &mut Vec<Diagnostic>) {
    unknown_keys(&series.extra, base, diagnostics);
    if let Some(encode) = &series.encode {
        unknown_keys(&encode.extra, &format!("{base}.encode"), diagnostics);
    }
    if let Some(style) = &series.line_style {
        unknown_keys(&style.extra, &format!("{base}.lineStyle"), diagnostics);
    }
    if let Some(style) = &series.area_style {
        unknown_keys(&style.extra, &format!("{base}.areaStyle"), diagnostics);
    }
    if let Some(style) = &series.item_style {
        unknown_keys(&style.extra, &format!("{base}.itemStyle"), diagnostics);
    }
    if let Some(sort) = series.sort.as_ref()
        && !matches!(sort, Value::String(_) | Value::Null)
    {
        diagnostics.push(Diagnostic::warning(
            format!("{base}.sort"),
            "sunburst `sort` accepts `'desc'`, `'asc'`, or `null`; `'desc'` is assumed",
        ));
    }
    if series
        .levels
        .as_ref()
        .is_some_and(|levels| matches!(levels, Value::Array(items) if !items.is_empty()))
    {
        diagnostics.push(Diagnostic::unsupported(
            format!("{base}.levels"),
            "sunburst per-level styling",
            Phase::P2,
        ));
    }
    if let Some(label) = &series.label {
        unknown_keys(&label.extra, &format!("{base}.label"), diagnostics);
        if let Some(formatter) = &label.formatter
            && let Err(error) = crate::parse_formatter(formatter)
        {
            diagnostics.push(Diagnostic::new(
                "invalid-formatter",
                Severity::Warning,
                format!("{base}.label.formatter"),
                format!("{error}; default formatting is used"),
            ));
        }
    }
    for (index, item) in series.data.iter().enumerate() {
        if let Some(echan_model::DataItem::Object(named)) = item {
            collect_named_data(named, &format!("{base}.data[{index}]"), diagnostics);
        }
    }
    if let Some(mark_line) = &series.mark_line {
        unknown_keys(&mark_line.extra, &format!("{base}.markLine"), diagnostics);
        if let Some(style) = &mark_line.line_style {
            unknown_keys(
                &style.extra,
                &format!("{base}.markLine.lineStyle"),
                diagnostics,
            );
        }
        if let Some(label) = &mark_line.label {
            unknown_keys(&label.extra, &format!("{base}.markLine.label"), diagnostics);
        }
        for (index, entry) in mark_line.data.iter().enumerate() {
            match entry {
                echan_model::MarkLineEntry::Object(item) => {
                    unknown_keys(
                        &item.extra,
                        &format!("{base}.markLine.data[{index}]"),
                        diagnostics,
                    );
                }
                echan_model::MarkLineEntry::Between(pair) => {
                    for (position, item) in pair.iter().enumerate() {
                        unknown_keys(
                            &item.extra,
                            &format!("{base}.markLine.data[{index}][{position}]"),
                            diagnostics,
                        );
                    }
                }
                echan_model::MarkLineEntry::Pair(_) => {}
            }
        }
    }
}

fn validate(
    option: &EChartsOption,
    limits: &ResourceLimits,
    control: &OperationControl,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Diagnostic> {
    if option.series.len() > limits.max_series {
        return Err(Diagnostic::new(
            "resource-limit",
            Severity::Error,
            "$.series",
            format!(
                "{} series exceed the {} series cap",
                option.series.len(),
                limits.max_series
            ),
        ));
    }

    let mut total_points = 0usize;
    for (index, series) in option.series.iter().enumerate() {
        check_operation(control)?;
        let base = format!("$.series[{index}]");
        match series.kind() {
            "line" | "bar" | "scatter" | "pie" | "candlestick" | "gauge" | "heatmap" | "radar"
            | "sunburst" | "parallel" => {}
            "" => diagnostics.push(Diagnostic::warning(
                base.clone(),
                "series type is missing; the series is ignored",
            )),
            "custom" => diagnostics.push(Diagnostic::unsupported(
                base.clone(),
                "custom series (`renderItem` is diagnostic-only, D6)",
                Phase::P2,
            )),
            other => diagnostics.push(Diagnostic::unsupported(
                base.clone(),
                format!("series type `{other}`"),
                phase_for_series(other),
            )),
        }

        if series.data.len() > limits.max_points_per_series {
            return Err(Diagnostic::new(
                "resource-limit",
                Severity::Error,
                format!("{base}.data"),
                format!(
                    "{} points exceed the {} points-per-series cap",
                    series.data.len(),
                    limits.max_points_per_series
                ),
            ));
        }
        total_points += series.data.len();
        if total_points > limits.max_total_points {
            return Err(Diagnostic::new(
                "resource-limit",
                Severity::Error,
                format!("{base}.data"),
                format!("total points exceed the {} cap", limits.max_total_points),
            ));
        }

        if let Some(system) = &series.coordinate_system
            && system != "cartesian2d"
            && system != "polar"
            && system != "radar"
        {
            diagnostics.push(Diagnostic::unsupported(
                format!("{base}.coordinateSystem"),
                format!("coordinate system `{system}`"),
                Phase::P1,
            ));
        }

        if series.kind() == "heatmap" {
            let x_category = axis_is_category(option.x_axis());
            let y_category = axis_is_category(option.y_axis());
            if !(x_category && y_category) {
                diagnostics.push(Diagnostic::unsupported(
                    format!("{base}.type"),
                    "heatmap on non-category Cartesian axes",
                    Phase::P1,
                ));
            }
            if [option.x_axis(), option.y_axis()]
                .into_iter()
                .flatten()
                .any(|axis| {
                    matches!(
                        axis.boundary_gap,
                        Some(echan_model::BoundaryGap::Bool(false))
                    )
                })
            {
                diagnostics.push(Diagnostic::unsupported(
                    format!("{base}.type"),
                    "heatmap with `boundaryGap: false`",
                    Phase::P1,
                ));
            }
            if option.visual_map.is_none() {
                diagnostics.push(Diagnostic::warning(
                    base.clone(),
                    "heatmap requires a `visualMap`; the series colour is used for every cell",
                ));
            }
            if series.item_style.is_some() {
                diagnostics.push(Diagnostic::warning(
                    format!("{base}.itemStyle"),
                    "heatmap `itemStyle` is accepted but not rendered; the visualMap colour is used",
                ));
            }
        }
    }

    for (name, axis) in [
        ("xAxis", option.x_axis()),
        ("yAxis", option.y_axis()),
        ("angleAxis", option.angle_axis()),
        ("radiusAxis", option.radius_axis()),
    ] {
        if let Some(axis) = axis
            && let Some(axis_type) = axis.axis_type
            && matches!(axis_type, AxisType::Time)
        {
            diagnostics.push(Diagnostic::unsupported(
                format!("$.{name}.type"),
                format!("{} axis", axis_type_name(axis_type)),
                Phase::P1,
            ));
        }
    }

    if let Some(legend) = &option.legend
        && let LegendOption::One(legend) = legend
        && legend.show == Some(false)
    {
        diagnostics.push(Diagnostic::info(
            "$.legend.show",
            "legend hidden; the legend component is skipped",
        ));
    }

    Ok(())
}

/// ECharts' axis-type default (`coord/axisModelCreator.ts#getAxisType`):
/// explicit `type`, else `category` when the axis declares `data`, else value.
fn axis_is_category(axis: Option<&Axis>) -> bool {
    let Some(axis) = axis else {
        return false;
    };
    match axis.axis_type {
        Some(AxisType::Category) => true,
        None => !axis.data.is_empty(),
        _ => false,
    }
}

fn phase_for_series(kind: &str) -> Phase {
    match kind {
        "radar" | "heatmap" | "boxplot" | "map" | "graph" | "sankey" | "funnel" | "themeRiver"
        | "sunburst" | "treemap" | "parallel" | "pictorialBar" | "effectScatter" | "lines"
        | "chord" => Phase::P1,
        _ => Phase::P2,
    }
}

fn axis_type_name(axis_type: AxisType) -> &'static str {
    match axis_type {
        AxisType::Value => "value",
        AxisType::Category => "category",
        AxisType::Time => "time",
        AxisType::Log => "log",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> ParsedOption {
        parse_option(
            text,
            &ResourceLimits::default(),
            &OperationControl::default(),
        )
        .unwrap()
    }

    #[test]
    fn accepts_minimal_line_chart() {
        let parsed = parse(
            r#"{
                "xAxis": { "type": "category", "data": ["a", "b"] },
                "yAxis": { "type": "value" },
                "series": [{ "type": "line", "data": [1, 2] }]
            }"#,
        );
        assert_eq!(parsed.option.series.len(), 1);
        assert!(
            parsed
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity != Severity::Error)
        );
    }

    #[test]
    fn rejects_trailing_comma() {
        let error = parse_option(
            r#"{ "series": [], }"#,
            &ResourceLimits::default(),
            &OperationControl::default(),
        )
        .unwrap_err();
        assert_eq!(error.code, "invalid-json");
    }

    #[test]
    fn reports_unknown_key_with_path() {
        let parsed = parse(r#"{ "series": [], "mystery": 1 }"#);
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "unknown-key" && diagnostic.path == "$.mystery"
        }));
    }

    #[test]
    fn accepts_and_ignores_tooltip() {
        // D8: tooltip is accepted in P0 and does not produce a diagnostic.
        let parsed = parse(r#"{ "tooltip": { "trigger": "axis" }, "series": [] }"#);
        assert!(parsed.diagnostics.is_empty());
        assert!(parsed.option.tooltip.is_some());
    }

    #[test]
    fn admits_matrix_component_without_unknown_key_warnings() {
        let parsed = parse(
            r#"{
                "matrix": {
                    "x": { "data": ["Mon", { "value": "Tue", "size": 40 }], "levelSize": 40 },
                    "y": { "data": ["am", "pm"], "levelSize": "10%" },
                    "corner": { "data": [{ "coord": [-1, -1], "value": "Time" }] },
                    "body": { "data": [{ "coord": [null, 1], "coordClamp": true, "mergeCells": true, "value": "Break" }] }
                },
                "grid": { "id": "0|0", "coordinateSystem": "matrix", "coord": ["Mon", "am"] },
                "xAxis": { "type": "category", "id": "0|0", "gridId": "0|0" },
                "yAxis": { "type": "value", "id": "0|0", "gridId": "0|0" },
                "series": [{ "type": "line", "xAxisId": "0|0", "yAxisId": "0|0", "data": [1, 2] }]
            }"#,
        );
        assert!(parsed.option.matrix.is_some());
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    }

    #[test]
    fn diagnoses_data_zoom_as_a_p1_snapshot_gap() {
        let parsed = parse(
            r#"{
                "dataZoom": [{ "type": "slider" }, { "type": "inside" }],
                "series": []
            }"#,
        );
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "unsupported-feature"
                && diagnostic.path == "$.dataZoom"
                && diagnostic.phase == Some(Phase::P1)
        }));
    }

    #[test]
    fn reports_unknown_matrix_key_with_path() {
        let parsed = parse(r#"{ "matrix": { "mystery": 1 }, "series": [] }"#);
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "unknown-key" && diagnostic.path == "$.matrix.mystery"
        }));
    }

    #[test]
    fn rejects_javascript_formatter() {
        let parsed = parse(
            r#"{
                "xAxis": {
                    "type": "category",
                    "data": ["a"],
                    "axisLabel": { "formatter": "function (v) { return v / 1e9; }" }
                },
                "yAxis": { "type": "value" },
                "series": [{ "type": "line", "data": [1] }]
            }"#,
        );
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "js-formatter-rejected"
                && diagnostic.path == "$.xAxis.axisLabel.formatter"
        }));
    }

    #[test]
    fn accepts_value_placeholder_formatter() {
        let parsed = parse(
            r#"{
                "xAxis": { "type": "category", "data": ["a"] },
                "yAxis": { "type": "value", "axisLabel": { "formatter": "{value}°" } },
                "series": [{ "type": "line", "data": [1] }]
            }"#,
        );
        assert!(
            !parsed
                .diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.code == "invalid-formatter" })
        );
    }

    #[test]
    fn accepts_polar_option_with_explicit_interval() {
        let parsed = parse(
            r#"{
                "polar": { "center": ["50%", "55%"], "radius": "75%" },
                "angleAxis": { "type": "value", "min": -180, "max": 180, "interval": 30 },
                "radiusAxis": { "type": "value", "min": 0, "max": 1 },
                "series": [{ "type": "line", "coordinateSystem": "polar",
                             "data": [[0.5, -30], [0.7, 20]] }]
            }"#,
        );
        assert!(parsed.option.polar.is_some());
        assert_eq!(
            parsed.option.angle_axis().and_then(Axis::explicit_interval),
            Some(30.0)
        );
        assert!(parsed.diagnostics.iter().all(|diagnostic| {
            !(diagnostic.code == "unsupported-feature"
                && diagnostic.path == "$.series[0].coordinateSystem")
        }));
    }

    #[test]
    fn admits_axis_show_false_without_an_unknown_key_warning() {
        let parsed = parse(
            r#"{
                "xAxis": { "type": "value", "min": -1, "max": 1 },
                "yAxis": { "type": "value", "min": -1, "max": 1, "show": false },
                "series": [{ "type": "line", "data": [[-1, -1], [1, 1]] }]
            }"#,
        );
        assert_eq!(
            parsed.option.y_axis().and_then(|axis| axis.show),
            Some(false)
        );
        assert!(
            parsed
                .diagnostics
                .iter()
                .all(|diagnostic| !diagnostic.path.starts_with("$.yAxis.show"))
        );
    }

    #[test]
    fn admits_log_axis_and_keeps_time_as_a_p1_diagnostic() {
        let log = parse(
            r#"{ "xAxis": { "type": "log" }, "yAxis": { "type": "value" },
                 "series": [{ "type": "line", "data": [[1e-7, 1], [1e-1, 2]] }] }"#,
        );
        assert!(
            log.diagnostics
                .iter()
                .all(|diagnostic| diagnostic.path != "$.xAxis.type")
        );

        let time = parse(
            r#"{ "xAxis": { "type": "time" }, "yAxis": { "type": "value" },
                 "series": [{ "type": "line", "data": [1] }] }"#,
        );
        assert!(time.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "unsupported-feature" && diagnostic.path == "$.xAxis.type"
        }));
    }

    #[test]
    fn diagnoses_unimplemented_series() {
        let parsed = parse(
            r#"{ "xAxis": { "type": "category", "data": ["a"] },
                 "yAxis": { "type": "value" },
                 "series": [{ "type": "sankey", "data": [1] }] }"#,
        );
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "unsupported-feature" && diagnostic.phase == Some(Phase::P1)
        }));
    }

    fn heatmap_json(visual_map: &str) -> String {
        format!(
            r#"{{
                "xAxis": {{ "type": "category", "data": ["a"], "splitArea": {{ "show": true }} }},
                "yAxis": {{ "type": "category", "data": ["b"] }},
                {visual_map}
                "series": [{{ "type": "heatmap", "data": [[0, 0, 12]] }}]
            }}"#
        )
    }

    #[test]
    fn accepts_heatmap_with_continuous_visual_map() {
        let parsed = parse(&heatmap_json(
            r##""visualMap": { "min": 0, "max": 100, "calculable": true,
                              "inRange": { "color": ["#e0f3f8", "#a50026"] } },"##,
        ));
        assert!(
            parsed.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            parsed.diagnostics
        );
        assert_eq!(parsed.option.series[0].kind(), "heatmap");
    }

    #[test]
    fn warns_when_heatmap_has_no_visual_map() {
        let parsed = parse(&heatmap_json(""));
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "warning" && diagnostic.path == "$.series[0]"
        }));
    }

    #[test]
    fn warns_for_unpainted_visual_map_keys() {
        let parsed = parse(&heatmap_json(
            r#""visualMap": { "min": 0, "max": 100, "inverse": true },"#,
        ));
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "warning" && diagnostic.path == "$.visualMap.inverse"
        }));
    }

    #[test]
    fn paints_visual_map_end_labels_without_a_diagnostic() {
        let parsed = parse(&heatmap_json(
            r#""visualMap": { "min": 0, "max": 100, "text": ["high", "low"] },"#,
        ));
        assert!(
            !parsed
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.path == "$.visualMap.text"),
            "unexpected diagnostic: {:?}",
            parsed.diagnostics
        );
    }

    #[test]
    fn rejects_heatmap_on_value_axes() {
        let parsed = parse(
            r#"{ "xAxis": { "type": "value" }, "yAxis": { "type": "value" },
                 "visualMap": { "min": 0, "max": 1 },
                 "series": [{ "type": "heatmap", "data": [[0, 0, 0.5]] }] }"#,
        );
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "unsupported-feature" && diagnostic.path == "$.series[0].type"
        }));
    }
}
