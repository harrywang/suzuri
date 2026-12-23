// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Touchstone option line: frequency unit, data format, parameter kind,
//! reference impedance, and the file version.
//!
//! Mirrors `snp_parse_header` in `../mars-doc/md2slides/lua/echarts.lua`
//! (l. 252), except that the version line is read as well: the Lua filter
//! reorders 2-port data as v1 unconditionally, which corrupts v2 files.

/// Frequency unit declared on the option line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreqUnit {
    Hz,
    KHz,
    MHz,
    GHz,
}

impl FreqUnit {
    pub fn scale(self) -> f64 {
        match self {
            Self::Hz => 1.0,
            Self::KHz => 1e3,
            Self::MHz => 1e6,
            Self::GHz => 1e9,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hz => "Hz",
            Self::KHz => "kHz",
            Self::MHz => "MHz",
            Self::GHz => "GHz",
        }
    }
}

/// Stored S-parameter format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFormat {
    /// Linear magnitude and angle in degrees.
    Ma,
    /// Magnitude in dB and angle in degrees.
    Db,
    /// Real and imaginary parts.
    Ri,
}

impl DataFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ma => "MA",
            Self::Db => "DB",
            Self::Ri => "RI",
        }
    }
}

/// Parameter kind declared on the option line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Param {
    S,
    Y,
    Z,
    H,
    G,
}

/// Parsed Touchstone option line plus the file version.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    pub freq_unit: FreqUnit,
    pub format: DataFormat,
    pub param: Param,
    pub reference_ohm: f64,
    /// Touchstone major version: 2 when a `[Version] 2.x` keyword appears,
    /// otherwise 1.
    pub version_major: u8,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            freq_unit: FreqUnit::GHz,
            format: DataFormat::Ma,
            param: Param::S,
            reference_ohm: 50.0,
            version_major: 1,
        }
    }
}

/// Reads the option line and the version keyword.
///
/// Missing data defaults to `GHz`, `MA`, `S`, and 50 ohms, matching the Lua
/// filter. Words are matched whole, so `dB` never selects the `Hz` unit.
pub(crate) fn parse_header(text: &str) -> Header {
    let mut header = Header {
        version_major: parse_version_major(text),
        ..Header::default()
    };

    let Some(line) = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with('#'))
    else {
        return header;
    };

    let upper = line.to_uppercase();
    let tokens: Vec<&str> = upper
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|token| !token.is_empty())
        .collect();

    for (index, token) in tokens.iter().enumerate() {
        match token.trim_start_matches('#') {
            "HZ" => header.freq_unit = FreqUnit::Hz,
            "KHZ" => header.freq_unit = FreqUnit::KHz,
            "MHZ" => header.freq_unit = FreqUnit::MHz,
            "GHZ" => header.freq_unit = FreqUnit::GHz,
            "RI" => header.format = DataFormat::Ri,
            "DB" => header.format = DataFormat::Db,
            "MA" => header.format = DataFormat::Ma,
            "S" => header.param = Param::S,
            "Y" => header.param = Param::Y,
            "Z" => header.param = Param::Z,
            "H" => header.param = Param::H,
            "G" => header.param = Param::G,
            "R" => {
                if let Some(value) = tokens.get(index + 1)
                    && let Ok(ohm) = value.parse::<f64>()
                {
                    header.reference_ohm = ohm;
                }
            }
            _ => {}
        }
    }

    header
}

fn parse_version_major(text: &str) -> u8 {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('[') else {
            continue;
        };
        let Some((keyword, rest)) = rest.split_once(']') else {
            continue;
        };
        if !keyword.trim().eq_ignore_ascii_case("version") {
            continue;
        }
        let major = rest
            .split_whitespace()
            .next()
            .and_then(|version| version.split('.').next())
            .and_then(|major| major.parse::<u8>().ok())
            .unwrap_or(1);
        return if major >= 2 { 2 } else { 1 };
    }
    1
}

#[cfg(test)]
mod tests {
    use super::{DataFormat, FreqUnit, Header, Param, parse_header};

    #[test]
    fn parses_hz_ma_header() {
        let header = parse_header("# Hz S MA R 50\n");
        assert_eq!(header.freq_unit, FreqUnit::Hz);
        assert_eq!(header.format, DataFormat::Ma);
        assert_eq!(header.param, Param::S);
        assert_eq!(header.reference_ohm, 50.0);
    }

    #[test]
    fn parses_ghz_ri_header_with_reference() {
        let header = parse_header("# GHZ S RI R 75\n");
        assert_eq!(header.freq_unit, FreqUnit::GHz);
        assert_eq!(header.format, DataFormat::Ri);
        assert_eq!(header.reference_ohm, 75.0);
    }

    #[test]
    fn db_is_not_read_as_the_hz_unit() {
        let header = parse_header("# MHz Y DB R 50\n");
        assert_eq!(header.freq_unit, FreqUnit::MHz);
        assert_eq!(header.format, DataFormat::Db);
        assert_eq!(header.param, Param::Y);
    }

    #[test]
    fn missing_header_uses_the_lua_defaults() {
        assert_eq!(parse_header("! no option line\n1 2 3\n"), Header::default());
        assert_eq!(Header::default().freq_unit, FreqUnit::GHz);
        assert_eq!(Header::default().format, DataFormat::Ma);
        assert_eq!(Header::default().param, Param::S);
        assert_eq!(Header::default().reference_ohm, 50.0);
    }

    #[test]
    fn reads_version_two() {
        assert_eq!(
            parse_header("[Version] 2.0\n# GHZ S RI R 50\n").version_major,
            2
        );
        assert_eq!(parse_header("# GHZ S RI R 50\n").version_major, 1);
        assert_eq!(
            parse_header("! comment\n[version] 2.0\n# GHZ S MA R 50\n").version_major,
            2
        );
    }
}
