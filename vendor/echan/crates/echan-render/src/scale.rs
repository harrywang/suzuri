// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Axis scales.
//!
//! Semantics are taken from the pinned ECharts 6.0.0 sources:
//!
//! * interval extent and ticks — `src/scale/Interval.ts` (`calcNiceExtent`,
//!   `getTicks`) and `src/scale/helper.ts` (`intervalScaleNiceTicks`);
//! * nice-number rounding — `src/util/number.ts` (`nice`,
//!   `quantityExponent`, `getPrecision`, `addCommas`);
//! * category bands — `src/coord/Axis.ts` (`getBandWidth`), with
//!   `onBand = boundaryGap` from `src/coord/axisDefault.ts`.
//!
//! Values are normalized to `[0, 1]`; the caller maps that onto pixels with the
//! orientation it needs (x grows right, y grows up).

/// Value-axis interval scale.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearScale {
    pub min: f64,
    pub max: f64,
    pub interval: f64,
    /// Ticks inside `[min, max]`, in ascending order.
    pub ticks: Vec<f64>,
    /// Digits used for tick labels (ECharts' `getPrecision`).
    pub label_precision: usize,
}

impl LinearScale {
    /// Build a scale from data and optional user bounds.
    ///
    /// `include_zero` is ECharts' default (`scale: false`): a value axis with
    /// only positive data starts at 0, and one with only negative data ends at
    /// 0. Explicit `min`/`max` always win.
    pub fn new(
        data_min: f64,
        data_max: f64,
        user_min: Option<f64>,
        user_max: Option<f64>,
        split_number: f64,
        include_zero: bool,
    ) -> Self {
        Self::with_interval(
            data_min,
            data_max,
            user_min,
            user_max,
            split_number,
            include_zero,
            None,
        )
    }

    /// Build a scale with an optional explicit tick interval.
    ///
    /// ECharts applies `axis.interval` after the nice extent
    /// (`axisHelper.ts#niceScaleExtent` → `Interval.ts#setInterval`), so the
    /// explicit value replaces the computed interval while the user bounds keep
    /// their sides pinned.
    #[allow(clippy::too_many_arguments)]
    pub fn with_interval(
        data_min: f64,
        data_max: f64,
        user_min: Option<f64>,
        user_max: Option<f64>,
        split_number: f64,
        include_zero: bool,
        user_interval: Option<f64>,
    ) -> Self {
        let mut min = user_min.unwrap_or(data_min);
        let mut max = user_max.unwrap_or(data_max);

        if user_min.is_none() && user_max.is_none() && include_zero {
            if min > 0.0 {
                min = 0.0;
            }
            if max < 0.0 {
                max = 0.0;
            }
        }

        if !min.is_finite() || !max.is_finite() {
            min = 0.0;
            max = 1.0;
        }
        if min == max {
            if min == 0.0 {
                max = 1.0;
            } else {
                let expand = min.abs() / 2.0;
                if user_max.is_none() {
                    max += expand;
                }
                if user_min.is_none() {
                    min -= expand;
                }
            }
        }
        if max < min {
            std::mem::swap(&mut min, &mut max);
        }

        let split_number = if split_number >= 1.0 {
            split_number
        } else {
            5.0
        };
        let span = max - min;
        // `niceScaleExtent` first calls `calcNiceExtent` with the automatic
        // interval, then `Interval.ts#setInterval` replaces the interval while
        // resetting `_niceExtent` to the already-niced extent. The nice bounds
        // therefore come from the automatic interval, not the user one.
        let auto_interval = nice(span / split_number, true);
        let expanded_min = round(
            (min / auto_interval).floor() * auto_interval,
            get_precision(auto_interval) + 2,
        );
        let expanded_max = round(
            (max / auto_interval).ceil() * auto_interval,
            get_precision(auto_interval) + 2,
        );
        let min = user_min.unwrap_or(expanded_min);
        let max = user_max.unwrap_or(expanded_max);
        let explicit_interval = user_interval.filter(|value| *value > 0.0 && value.is_finite());
        let interval = explicit_interval.unwrap_or(auto_interval);

        let label_precision = get_precision(interval)
            .max(get_precision(min))
            .max(get_precision(max));
        let mut ticks = Vec::new();
        if explicit_interval.is_some() {
            // `Interval.ts#getTicks` after `setInterval`: ticks start at the
            // niced extent start, step by the user interval, and the extent end
            // is appended when the last tick falls short. A huge interval
            // (the deck uses `Number.MAX_SAFE_INTEGER`) therefore yields only
            // the two boundary labels.
            let precision = label_precision.min(12);
            let mut value = min;
            while value <= max + auto_interval * 1e-9 {
                let tick = round(value, precision);
                if ticks.last().is_some_and(|last| *last == tick) {
                    break;
                }
                ticks.push(tick);
                if ticks.len() > 10_000 {
                    ticks.clear();
                    break;
                }
                value = round(value + interval, precision);
            }
            if ticks.is_empty() {
                ticks.push(min);
                if max != min {
                    ticks.push(max);
                }
            } else if let Some(last) = ticks.last().copied()
                && max > last
            {
                // `Interval.ts#getTicks`: the extent end is appended whenever
                // the last niced tick falls short of it, whatever the step.
                ticks.push(round(max, precision));
            }
        } else {
            // `helper.ts#intervalScaleNiceTicks` keeps the nice extent *inside*
            // the data extent (`ceil(min / interval)`, `floor(max / interval)`),
            // and `Interval.ts#getTicks` therefore emits the raw extent start
            // whenever it is not on that inner grid. The axis-label overlap pass
            // may hide its text later (`fixMinMaxLabelShow`).
            let start = (min / interval).ceil() as i64;
            let end = (max / interval).floor() as i64;
            if start <= end {
                let nice_min = start as f64 * interval;
                if min < nice_min - interval * 1e-9 {
                    ticks.push(min);
                }
            }
            for step in start..=end {
                let value = round(step as f64 * interval, label_precision.min(12));
                if value >= min - interval * 1e-9 && value <= max + interval * 1e-9 {
                    ticks.push(if value == -0.0 { 0.0 } else { value });
                }
            }
            if ticks.is_empty() {
                ticks.push(min);
                if max != min {
                    ticks.push(max);
                }
            } else if let Some(last) = ticks.last().copied()
                && max > last
            {
                // `Interval.ts#getTicks`: when the last nice tick is smaller
                // than the pinned extent end, ECharts appends the extent end
                // itself.
                ticks.push(round(max, label_precision.min(12)));
            }
        }

        Self {
            min,
            max,
            interval,
            ticks,
            label_precision,
        }
    }

    /// Normalize a value to `[0, 1]` (clamped).
    pub fn normalize(&self, value: f64) -> f64 {
        if self.max == self.min {
            return 0.0;
        }
        ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
    }

    /// Format one tick with ECharts' default value-axis label.
    pub fn label(&self, value: f64) -> String {
        let precision = get_precision(value).min(12);
        let rounded = round(value, precision);
        add_commas(rounded, precision)
    }
}

/// Logarithmic value scale.
///
/// ECharts keeps a `LogScale` on top of an interval scale working in log space
/// (`src/scale/Log.ts`): the extent is logged, the interval logic of
/// `Interval.ts#calcNiceExtent` runs there, and `getTicks` maps each nice value
/// back with `base^v`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogScale {
    pub base: f64,
    pub min: f64,
    pub max: f64,
    /// Interval in log space.
    pub interval: f64,
    /// Ticks in data space, ascending.
    pub ticks: Vec<f64>,
    pub label_precision: usize,
}

impl LogScale {
    pub fn new(
        data_min: f64,
        data_max: f64,
        user_min: Option<f64>,
        user_max: Option<f64>,
        split_number: f64,
        base: f64,
    ) -> Self {
        let base = if base > 1.0 { base } else { 10.0 };
        let positive = |value: f64, fallback: f64| {
            if value.is_finite() && value > 0.0 {
                value
            } else {
                fallback
            }
        };
        let data_min = positive(data_min, 1.0);
        let data_max = positive(data_max, 10.0).max(data_min);

        // `LogScale.setExtent`: store the extent in log space.
        let mut lo = user_min
            .filter(|value| *value > 0.0)
            .unwrap_or(data_min)
            .log(base);
        let mut hi = user_max
            .filter(|value| *value > 0.0)
            .unwrap_or(data_max)
            .log(base);
        if !lo.is_finite() || !hi.is_finite() {
            lo = 0.0;
            hi = 1.0;
        }
        if lo == hi {
            hi = lo + 1.0;
        }
        if hi < lo {
            std::mem::swap(&mut lo, &mut hi);
        }

        let split_number = if split_number >= 1.0 {
            split_number
        } else {
            10.0
        };
        let span = hi - lo;
        // `LogScale.calcNiceTicks`.
        let mut interval = quantity(span);
        if split_number / span * interval <= 0.5 {
            interval *= 10.0;
        }
        while interval != 0.0 && interval.abs() < 1.0 {
            interval *= 10.0;
        }
        let precision = get_precision(interval) + 2;
        let nice_lo = round((lo / interval).ceil() * interval, precision);
        let nice_hi = round((hi / interval).floor() * interval, precision);

        // `Interval.calcNiceExtent` expands the logged extent; an explicit
        // `min`/`max` pins its side (`fixMin`/`fixMax`).
        let lo = match user_min.filter(|value| *value > 0.0) {
            Some(_) => lo,
            None => round((lo / interval).floor() * interval, precision),
        };
        let hi = match user_max.filter(|value| *value > 0.0) {
            Some(_) => hi,
            None => round((hi / interval).ceil() * interval, precision),
        };

        // `Interval.getTicks` then `LogScale.getTicks`.
        let mut logged = Vec::new();
        if lo < nice_lo {
            logged.push(lo);
        }
        let mut tick = nice_lo;
        while tick <= nice_hi + 1e-9 {
            logged.push(tick);
            let next = round(tick + interval, precision);
            if next == tick {
                break;
            }
            tick = next;
        }
        if let Some(last) = logged.last()
            && hi > *last
        {
            logged.push(hi);
        }
        let ticks: Vec<f64> = logged
            .into_iter()
            .map(|value| {
                let actual = base.powf(value);
                if actual == 0.0 { 0.0 } else { actual }
            })
            .collect();

        Self {
            base,
            min: base.powf(lo),
            max: base.powf(hi),
            interval,
            ticks,
            label_precision: get_precision(interval),
        }
    }

    /// Normalize a value to `[0, 1]` in log space (clamped).
    pub fn normalize(&self, value: f64) -> f64 {
        if value <= 0.0 || !value.is_finite() {
            return 0.0;
        }
        let log_min = self.min.log(self.base);
        let log_max = self.max.log(self.base);
        if log_max == log_min {
            return 0.0;
        }
        ((value.log(self.base) - log_min) / (log_max - log_min)).clamp(0.0, 1.0)
    }

    /// ECharts' default log-axis label: a plain decimal, never scientific.
    pub fn label(&self, value: f64) -> String {
        let precision = get_precision(value).min(12);
        add_commas(round(value, precision), precision)
    }
}

/// Category scale with ECharts' band semantics.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryScale {
    pub categories: Vec<String>,
    pub boundary_gap: bool,
}

impl CategoryScale {
    pub fn new(categories: Vec<String>, boundary_gap: bool) -> Self {
        Self {
            categories,
            boundary_gap,
        }
    }

    pub fn len(&self) -> usize {
        self.categories.len()
    }

    pub fn is_empty(&self) -> bool {
        self.categories.is_empty()
    }

    /// Band width for a plot length (`Axis.getBandWidth`).
    pub fn band_width(&self, length: f64) -> f64 {
        let count = self.categories.len().max(1);
        if self.boundary_gap {
            length / count as f64
        } else if count > 1 {
            length / (count - 1) as f64
        } else {
            length
        }
    }

    /// Normalized position of a category centre.
    pub fn normalize(&self, index: f64) -> f64 {
        let denom = (self.categories.len().max(1) - 1).max(1) as f64;
        if self.boundary_gap {
            (index + 0.5) / self.categories.len().max(1) as f64
        } else {
            (index / denom).clamp(0.0, 1.0)
        }
    }
}

/// ECharts `nice(val, round = true)`.
pub fn nice(value: f64, round: bool) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return 0.0;
    }
    let exponent = quantity_exponent(value);
    let exp10 = 10f64.powi(exponent);
    let fraction = value / exp10;
    let nice_fraction = if round {
        if fraction < 1.5 {
            1.0
        } else if fraction < 2.5 {
            2.0
        } else if fraction < 4.0 {
            3.0
        } else if fraction < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if fraction < 1.0 {
        1.0
    } else if fraction < 2.0 {
        2.0
    } else if fraction < 3.0 {
        3.0
    } else if fraction < 5.0 {
        5.0
    } else {
        10.0
    };
    nice_fraction * exp10
}

/// ECharts `quantityExponent`.
pub fn quantity_exponent(value: f64) -> i32 {
    if value == 0.0 || !value.is_finite() {
        return 0;
    }
    let mut exponent = value.abs().log10().floor() as i32;
    if value.abs() / 10f64.powi(exponent) >= 10.0 {
        exponent += 1;
    }
    exponent
}

/// ECharts `quantity(val)`.
pub fn quantity(value: f64) -> f64 {
    10f64.powi(quantity_exponent(value))
}

/// ECharts `getPrecision` for a value already on a decimal grid.
pub fn get_precision(value: f64) -> usize {
    if value == 0.0 || !value.is_finite() {
        return 0;
    }
    let value = value.abs();
    if value > 1e-14 {
        let mut scale = 1.0;
        for precision in 0..15 {
            if (value * scale).round() / scale == value {
                return precision;
            }
            scale *= 10.0;
        }
    }
    0
}

/// Round to `precision` decimals, avoiding `-0`.
pub fn round(value: f64, precision: usize) -> f64 {
    let factor = 10f64.powi(precision.min(15) as i32);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// ECharts `addCommas` with an explicit decimal precision.
fn add_commas(value: f64, precision: usize) -> String {
    let mut text = format!("{value:.precision$}");
    if precision > 0 {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    let (integer, fraction) = match text.split_once('.') {
        Some((integer, fraction)) => (integer.to_string(), Some(fraction.to_string())),
        None => (text, None),
    };
    let (sign, digits) = match integer.strip_prefix('-') {
        Some(digits) => ("-", digits.to_string()),
        None => ("", integer),
    };
    let mut grouped = String::new();
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(character);
    }
    match fraction {
        Some(fraction) if !fraction.is_empty() => format!("{sign}{grouped}.{fraction}"),
        _ => format!("{sign}{grouped}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_rounds_to_echarts_steps() {
        assert_eq!(nice(0.6, true), 0.5);
        assert_eq!(nice(2.0, true), 2.0);
        assert_eq!(nice(3.2, true), 3.0);
        assert_eq!(nice(7.1, true), 10.0);
    }

    #[test]
    fn includes_zero_for_positive_data() {
        let scale = LinearScale::new(1.0, 3.0, None, None, 5.0, true);
        assert_eq!(scale.min, 0.0);
        assert_eq!(scale.max, 3.0);
        assert_eq!(scale.interval, 0.5);
        assert_eq!(scale.ticks, vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0]);
        assert_eq!(scale.label(0.5), "0.5");
    }

    #[test]
    fn respects_explicit_bounds() {
        let scale = LinearScale::new(1.0, 3.0, Some(0.0), Some(10.0), 5.0, true);
        assert_eq!(scale.min, 0.0);
        assert_eq!(scale.max, 10.0);
        assert_eq!(scale.ticks, vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
    }

    #[test]
    fn appends_the_raw_extent_below_the_nice_extent() {
        // Deck histogram: `min`/`max` pin the data extent, whose start sits
        // below the nice extent; `Interval.ts#getTicks` emits it verbatim.
        let scale = LinearScale::new(
            -5.932235,
            6.299635,
            Some(-5.932235),
            Some(6.299635),
            5.0,
            false,
        );
        assert_eq!(scale.ticks.len(), 8);
        assert_eq!(scale.ticks.first().copied(), Some(-5.932235));
        assert_eq!(scale.ticks.last().copied(), Some(6.299635));
        assert_eq!(scale.label(scale.ticks[0]), "-5.932235");
        assert_eq!(scale.ticks[1..7], [-4.0, -2.0, 0.0, 2.0, 4.0, 6.0]);
    }

    #[test]
    fn category_band_centres_match_echarts() {
        let scale = CategoryScale::new(vec!["a".into(), "b".into(), "c".into(), "d".into()], true);
        assert_eq!(scale.normalize(0.0), 0.125);
        assert_eq!(scale.normalize(3.0), 0.875);
        assert_eq!(scale.band_width(600.0), 150.0);
    }

    #[test]
    fn formats_large_numbers_with_commas() {
        let scale = LinearScale::new(0.0, 12000.0, None, None, 5.0, true);
        assert_eq!(scale.label(12000.0), "12,000");
    }

    #[test]
    fn log_scale_matches_the_deck_frequency_axis() {
        // Chart 13 data extent; the reference axis spans 1e-7 .. 1e-1.
        let scale = LogScale::new(6.77733e-7, 0.0248176, None, None, 10.0, 10.0);
        let ticks: Vec<String> = scale.ticks.iter().map(|tick| scale.label(*tick)).collect();
        assert_eq!(
            ticks,
            vec![
                "0.0000001",
                "0.000001",
                "0.00001",
                "0.0001",
                "0.001",
                "0.01",
                "0.1"
            ]
        );
        assert!((scale.min - 1e-7).abs() < 1e-15);
        assert!((scale.max - 1e-1).abs() < 1e-12);
        assert!((scale.normalize(1e-6) - 1.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn log_scale_respects_explicit_bounds() {
        let scale = LogScale::new(1e-6, 1e-2, Some(1e-5), Some(1e-3), 10.0, 10.0);
        assert!((scale.min - 1e-5).abs() < 1e-18);
        assert!((scale.max - 1e-3).abs() < 1e-16);
    }
}
