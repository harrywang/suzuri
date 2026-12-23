// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Touchstone plotting modes: the `modes="…"` attribute grammar, group
//! compatibility, port resolution, and filename/default fallbacks.
//!
//! Mirrors `snp_get_mode_info`, `snp_mode_label`, `snp_mode_group`,
//! `snp_default_modes`, and `snp_resolve_modes` in
//! `../mars-doc/md2slides/lua/echarts.lua` (l. 429-591, 932-1032), with one
//! deliberate difference: a mode dropped from a mixed list warns with
//! `source.mode-group` instead of disappearing silently.

use echan_model::{Diagnostic, Severity};

/// Compatibility group of a mode. Only modes of the reference (first valid)
/// group are plotted into one chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeGroup {
    /// Linear magnitude (`magSij`).
    Mag,
    /// Magnitude in dB (`magSij_dB`).
    Db,
    /// Phase in degrees (`angSij`).
    Ang,
    /// Real part (`reSij`).
    Re,
    /// Imaginary part (`imSij`).
    Im,
    /// Smith chart (`Sij_smith`).
    Smith,
    /// Polar chart (`Sij_polar`).
    Polar,
    /// Dimensionless stability factors: K, |Δ|, µ, µ′.
    Stab,
    /// dB stability factors: |Δ|_dB, µ_dB, µ′_dB.
    StabDb,
    /// Stability circles in the source or load plane.
    StabCircles,
}

impl ModeGroup {
    /// The Lua group string (`dB`, `stab`, `stab_dB`, `stab_circles`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mag => "mag",
            Self::Db => "dB",
            Self::Ang => "ang",
            Self::Re => "re",
            Self::Im => "im",
            Self::Smith => "smith",
            Self::Polar => "polar",
            Self::Stab => "stab",
            Self::StabDb => "stab_dB",
            Self::StabCircles => "stab_circles",
        }
    }
}

/// Plane a stability circle lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    /// Source plane (ΓS).
    Source,
    /// Load plane (ΓL).
    Load,
}

/// One plotting mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeKind {
    /// Linear magnitude.
    Mag,
    /// Magnitude in dB.
    MagDb,
    /// Phase in degrees.
    Ang,
    /// Real part.
    Re,
    /// Imaginary part.
    Im,
    /// Smith chart point path.
    Smith,
    /// Polar chart point path.
    Polar,
    /// Rollett stability factor K.
    Rollet,
    /// Determinant |Δ|.
    Det,
    /// Determinant |Δ| in dB.
    DetDb,
    /// Edwards–Sinsky µ.
    Mu,
    /// Edwards–Sinsky µ in dB.
    MuDb,
    /// Edwards–Sinsky µ′.
    MuPrime,
    /// Edwards–Sinsky µ′ in dB.
    MuPrimeDb,
    /// Stability circle in one plane.
    StabCircle(Plane),
}

/// A parsed mode with its optional port indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub kind: ModeKind,
    /// `(i, j)` of `Sij`; `None` for stability factors and circles.
    pub ports: Option<(usize, usize)>,
}

impl Mode {
    /// Legend/axis label, as `snp_mode_label` renders it.
    pub fn label(&self) -> String {
        let Some((i, j)) = self.ports else {
            return match self.kind {
                ModeKind::Rollet => "K".to_string(),
                ModeKind::Det | ModeKind::DetDb => "|Δ|".to_string(),
                ModeKind::Mu | ModeKind::MuDb => "µ".to_string(),
                ModeKind::MuPrime | ModeKind::MuPrimeDb => "µ′".to_string(),
                ModeKind::StabCircle(Plane::Source) => "Source stab. circle".to_string(),
                ModeKind::StabCircle(Plane::Load) => "Load stab. circle".to_string(),
                // Indexed kinds always carry ports; keep a stable fallback.
                _ => "S".to_string(),
            };
        };
        let sij = format!("S{i}{j}");
        match self.kind {
            ModeKind::Mag | ModeKind::MagDb => format!("|{sij}|"),
            ModeKind::Ang => format!("∠{sij}"),
            ModeKind::Re => format!("Re({sij})"),
            ModeKind::Im => format!("Im({sij})"),
            ModeKind::Smith | ModeKind::Polar => sij,
            _ => sij,
        }
    }

    /// Compatibility group, as `snp_mode_group` renders it.
    pub fn group(&self) -> ModeGroup {
        match self.kind {
            ModeKind::Mag => ModeGroup::Mag,
            ModeKind::MagDb => ModeGroup::Db,
            ModeKind::Ang => ModeGroup::Ang,
            ModeKind::Re => ModeGroup::Re,
            ModeKind::Im => ModeGroup::Im,
            ModeKind::Smith => ModeGroup::Smith,
            ModeKind::Polar => ModeGroup::Polar,
            ModeKind::DetDb | ModeKind::MuDb | ModeKind::MuPrimeDb => ModeGroup::StabDb,
            ModeKind::StabCircle(_) => ModeGroup::StabCircles,
            ModeKind::Rollet | ModeKind::Det | ModeKind::Mu | ModeKind::MuPrime => ModeGroup::Stab,
        }
    }
}

/// Parses one mode name; `None` when the spelling is not admitted.
///
/// Spellings are case-sensitive, exactly as the Lua filter matches them
/// (`magS11_dB`, `S11_smith`, `stab_circle_load`, …).
pub fn parse_mode(name: &str) -> Option<Mode> {
    // Stability factors first, as the Lua does: `_dB` is only meaningful for
    // det/mu/mup, while `rollet_dB` falls back to the linear K factor.
    let (word, in_db) = match name.strip_suffix("_dB") {
        Some(word) => (word, true),
        None => (name, false),
    };
    let word = match word {
        "rollett" => "rollet",
        "muprime" => "mup",
        other => other,
    };
    let factor = match word {
        "rollet" => Some(ModeKind::Rollet),
        "det" => Some(if in_db {
            ModeKind::DetDb
        } else {
            ModeKind::Det
        }),
        "mu" => Some(if in_db { ModeKind::MuDb } else { ModeKind::Mu }),
        "mup" | "mu_prime" => Some(if in_db {
            ModeKind::MuPrimeDb
        } else {
            ModeKind::MuPrime
        }),
        _ => None,
    };
    if let Some(kind) = factor {
        return Some(Mode { kind, ports: None });
    }

    let circle = match name {
        "stab_circle_source" => Some(Plane::Source),
        "stab_circle_load" => Some(Plane::Load),
        _ => None,
    };
    if let Some(plane) = circle {
        return Some(Mode {
            kind: ModeKind::StabCircle(plane),
            ports: None,
        });
    }

    let (kind, ports) = if let Some(ports) = indexed(name, "S", "_smith") {
        (ModeKind::Smith, ports)
    } else if let Some(ports) = indexed(name, "magS", "_dB") {
        (ModeKind::MagDb, ports)
    } else if let Some(ports) = indexed(name, "magS", "") {
        (ModeKind::Mag, ports)
    } else if let Some(ports) = indexed(name, "angS", "") {
        (ModeKind::Ang, ports)
    } else if let Some(ports) = indexed(name, "reS", "") {
        (ModeKind::Re, ports)
    } else if let Some(ports) = indexed(name, "imS", "") {
        (ModeKind::Im, ports)
    } else {
        let ports = indexed(name, "S", "_polar")?;
        (ModeKind::Polar, ports)
    };
    Some(Mode {
        kind,
        ports: Some(ports),
    })
}

/// Splits the `ij` part of a mode name, accepting both `S1_2` and `S12`.
fn indexed(name: &str, prefix: &str, suffix: &str) -> Option<(usize, usize)> {
    let rest = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if let Some((i, j)) = rest.split_once('_') {
        if i.is_empty() || j.is_empty() {
            return None;
        }
        if !is_digits(i) || !is_digits(j) {
            return None;
        }
        return Some((i.parse().ok()?, j.parse().ok()?));
    }
    if rest.len() >= 2 && is_digits(rest) {
        let (i, j) = rest.split_at(1);
        return Some((i.parse().ok()?, j.parse().ok()?));
    }
    None
}

fn is_digits(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Resolves the `modes` attribute (or the filename/default fallback).
///
/// Returns the kept modes, the reference group (default `dB`), and the
/// diagnostics for dropped or unknown modes. An empty mode list is an error:
/// the chart has nothing to plot.
pub fn resolve_modes(
    attribute: Option<&str>,
    file_stem: &str,
    ports: usize,
) -> (Vec<Mode>, ModeGroup, Vec<Diagnostic>) {
    let names: Vec<String> = match attribute.map(str::trim).filter(|text| !text.is_empty()) {
        Some(attribute) => attribute
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
        None => detect_names(file_stem, ports),
    };

    let mut diagnostics = Vec::new();
    let mut modes = Vec::new();
    let mut reference: Option<ModeGroup> = None;

    for name in &names {
        let Some(mode) = parse_mode(name) else {
            diagnostics.push(warning(
                "source.mode-unknown",
                format!("unknown plot mode '{name}': the chart skips it"),
            ));
            continue;
        };

        match mode.ports {
            None if ports != 2 => {
                diagnostics.push(warning(
                    "source.mode-ports",
                    format!(
                        "plot mode '{name}' needs a 2-port file (S11, S12, S21, S22); \
                         this file has {ports} port(s), so the mode is skipped"
                    ),
                ));
                continue;
            }
            Some((i, j)) if !(1..=ports).contains(&i) || !(1..=ports).contains(&j) => {
                diagnostics.push(warning(
                    "source.mode-port-range",
                    format!(
                        "plot mode '{name}' needs S{i}{j}, but the file has {ports} port(s); \
                         the mode is skipped"
                    ),
                ));
                continue;
            }
            _ => {}
        }

        let group = mode.group();
        let reference = *reference.get_or_insert(group);
        if group == reference {
            modes.push(mode);
        } else {
            diagnostics.push(warning(
                "source.mode-group",
                format!(
                    "plot mode '{name}' belongs to the '{}' group, but this chart already \
                     plots the '{}' group; the mode is skipped",
                    group.as_str(),
                    reference.as_str()
                ),
            ));
        }
    }

    if modes.is_empty() {
        diagnostics.push(Diagnostic::new(
            "source.modes",
            Severity::Error,
            "touchstone",
            format!(
                "no usable plot mode for '{}' ({ports} port(s)); pass modes=\"…\" or rename \
                 the file after a known mode",
                file_stem
            ),
        ));
    }

    (modes, reference.unwrap_or(ModeGroup::Db), diagnostics)
}

/// Mode names supplied by the filename suffix, or the per-port defaults.
fn detect_names(file_stem: &str, ports: usize) -> Vec<String> {
    // Old Smith suffix: `foo_S11_smith`.
    if let Some(head) = file_stem.strip_suffix("_smith")
        && let Some(ij) = head
            .rsplit('_')
            .next()
            .and_then(|word| word.strip_prefix('S'))
        && ij.len() == 2
        && is_digits(ij)
    {
        return vec![format!("S{ij}_smith")];
    }

    // Older still: `foo_magS11_dB`, `foo_angS21`, … (scan order from the Lua).
    let limit = ports.min(4);
    for i in 1..=limit {
        for j in 1..=limit {
            for name in [
                format!("magS{i}{j}_dB"),
                format!("magS{i}{j}"),
                format!("angS{i}{j}"),
            ] {
                if file_stem.ends_with(&format!("_{name}")) {
                    return vec![name];
                }
            }
        }
    }

    default_names(ports)
}

/// `snp_default_modes`: transmission plus every reflection term.
fn default_names(ports: usize) -> Vec<String> {
    match ports {
        1 => vec!["magS11_dB".to_string()],
        2 => vec!["magS21_dB".to_string(), "magS11_dB".to_string()],
        _ => {
            let mut names = vec!["magS21_dB".to_string()];
            for k in 1..=ports {
                names.push(format!("magS{k}{k}_dB"));
            }
            names
        }
    }
}

fn warning(code: &str, message: String) -> Diagnostic {
    Diagnostic::new(code, Severity::Warning, "touchstone", message)
}

#[cfg(test)]
mod tests {
    use super::{ModeGroup, ModeKind, Plane, parse_mode, resolve_modes};

    #[test]
    fn parses_every_documented_spelling() {
        type Case = (&'static str, ModeKind, Option<(usize, usize)>);
        let cases: &[Case] = &[
            ("magS11", ModeKind::Mag, Some((1, 1))),
            ("magS1_1", ModeKind::Mag, Some((1, 1))),
            ("magS21_dB", ModeKind::MagDb, Some((2, 1))),
            ("magS2_1_dB", ModeKind::MagDb, Some((2, 1))),
            ("angS21", ModeKind::Ang, Some((2, 1))),
            ("angS2_1", ModeKind::Ang, Some((2, 1))),
            ("reS11", ModeKind::Re, Some((1, 1))),
            ("imS22", ModeKind::Im, Some((2, 2))),
            ("S11_smith", ModeKind::Smith, Some((1, 1))),
            ("S1_1_smith", ModeKind::Smith, Some((1, 1))),
            ("S12_polar", ModeKind::Polar, Some((1, 2))),
            ("S1_2_polar", ModeKind::Polar, Some((1, 2))),
            ("rollet", ModeKind::Rollet, None),
            ("rollett", ModeKind::Rollet, None),
            ("det", ModeKind::Det, None),
            ("det_dB", ModeKind::DetDb, None),
            ("mu", ModeKind::Mu, None),
            ("mu_dB", ModeKind::MuDb, None),
            ("mup", ModeKind::MuPrime, None),
            ("mup_dB", ModeKind::MuPrimeDb, None),
            ("muprime", ModeKind::MuPrime, None),
            ("muprime_dB", ModeKind::MuPrimeDb, None),
            ("mu_prime", ModeKind::MuPrime, None),
            ("mu_prime_dB", ModeKind::MuPrimeDb, None),
            (
                "stab_circle_source",
                ModeKind::StabCircle(Plane::Source),
                None,
            ),
            ("stab_circle_load", ModeKind::StabCircle(Plane::Load), None),
        ];

        for (name, kind, ports) in cases {
            assert_eq!(
                parse_mode(name).map(|mode| (mode.kind, mode.ports)),
                Some((*kind, *ports)),
                "mode `{name}`"
            );
        }
    }

    #[test]
    fn unknown_spellings_are_rejected() {
        for name in ["magS11_deg", "angS21_dB", "S11", "smith", "mup_dB_dB", ""] {
            assert_eq!(parse_mode(name), None, "mode `{name}`");
        }
    }

    #[test]
    fn aliases_resolve_to_the_same_mode() {
        assert_eq!(parse_mode("rollet"), parse_mode("rollett"));
        assert_eq!(parse_mode("mup"), parse_mode("muprime"));
        assert_eq!(parse_mode("mup"), parse_mode("mu_prime"));
    }

    #[test]
    fn db_suffix_switches_only_det_mu_and_mup() {
        assert_eq!(parse_mode("det_dB").unwrap().kind, ModeKind::DetDb);
        assert_eq!(parse_mode("mu_dB").unwrap().kind, ModeKind::MuDb);
        assert_eq!(parse_mode("mup_dB").unwrap().kind, ModeKind::MuPrimeDb);
        assert_eq!(parse_mode("rollet_dB").unwrap().kind, ModeKind::Rollet);
        assert_eq!(parse_mode("rollet_dB").unwrap().group(), ModeGroup::Stab);
        assert_eq!(parse_mode("rollett_dB").unwrap().kind, ModeKind::Rollet);
    }

    #[test]
    fn labels_match_the_lua_filter() {
        assert_eq!(parse_mode("magS11_dB").unwrap().label(), "|S11|");
        assert_eq!(parse_mode("magS21").unwrap().label(), "|S21|");
        assert_eq!(parse_mode("angS21").unwrap().label(), "∠S21");
        assert_eq!(parse_mode("reS11").unwrap().label(), "Re(S11)");
        assert_eq!(parse_mode("imS22").unwrap().label(), "Im(S22)");
        assert_eq!(parse_mode("S12_smith").unwrap().label(), "S12");
        assert_eq!(parse_mode("S11_polar").unwrap().label(), "S11");
        assert_eq!(parse_mode("rollet").unwrap().label(), "K");
        assert_eq!(parse_mode("det_dB").unwrap().label(), "|Δ|");
        assert_eq!(parse_mode("mu").unwrap().label(), "µ");
        assert_eq!(parse_mode("mup_dB").unwrap().label(), "µ′");
        assert_eq!(
            parse_mode("stab_circle_source").unwrap().label(),
            "Source stab. circle"
        );
        assert_eq!(
            parse_mode("stab_circle_load").unwrap().label(),
            "Load stab. circle"
        );
    }

    #[test]
    fn groups_match_the_lua_filter() {
        assert_eq!(parse_mode("magS11").unwrap().group(), ModeGroup::Mag);
        assert_eq!(parse_mode("magS11_dB").unwrap().group(), ModeGroup::Db);
        assert_eq!(parse_mode("angS11").unwrap().group(), ModeGroup::Ang);
        assert_eq!(parse_mode("reS11").unwrap().group(), ModeGroup::Re);
        assert_eq!(parse_mode("imS11").unwrap().group(), ModeGroup::Im);
        assert_eq!(parse_mode("S11_smith").unwrap().group(), ModeGroup::Smith);
        assert_eq!(parse_mode("S11_polar").unwrap().group(), ModeGroup::Polar);
        assert_eq!(parse_mode("rollet").unwrap().group(), ModeGroup::Stab);
        assert_eq!(parse_mode("det_dB").unwrap().group(), ModeGroup::StabDb);
        assert_eq!(
            parse_mode("stab_circle_load").unwrap().group(),
            ModeGroup::StabCircles
        );
    }

    #[test]
    fn mixed_groups_keep_the_first_group_and_warn() {
        let (modes, group, diagnostics) = resolve_modes(Some("mu,magS11"), "amp", 2);
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].kind, ModeKind::Mu);
        assert_eq!(group, ModeGroup::Stab);
        let diagnostic = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "source.mode-group")
            .expect("group diagnostic");
        assert!(diagnostic.message.contains("magS11"));
    }

    #[test]
    fn out_of_range_port_is_dropped() {
        let (modes, _, diagnostics) = resolve_modes(Some("S13_smith"), "amp", 2);
        assert!(modes.is_empty());
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "source.mode-port-range")
        );
    }

    #[test]
    fn stability_factor_requires_two_ports() {
        let (modes, _, diagnostics) = resolve_modes(Some("rollett"), "amp", 1);
        assert!(modes.is_empty());
        let diagnostic = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "source.mode-ports")
            .expect("ports diagnostic");
        assert!(diagnostic.message.contains("2-port"));
    }

    #[test]
    fn unknown_mode_warns() {
        let (modes, _, diagnostics) = resolve_modes(Some("magS11,bogus"), "amp", 2);
        assert_eq!(modes.len(), 1);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "source.mode-unknown")
        );
    }

    #[test]
    fn defaults_follow_the_port_count() {
        let (modes, group, diagnostics) = resolve_modes(None, "amp", 1);
        assert_eq!(pool_labels(&modes), ["|S11|"]);
        assert_eq!(group, ModeGroup::Db);
        assert!(diagnostics.is_empty());

        let (modes, _, _) = resolve_modes(None, "amp", 2);
        assert_eq!(pool_labels(&modes), ["|S21|", "|S11|"]);

        let (modes, _, _) = resolve_modes(None, "amp", 3);
        assert_eq!(pool_labels(&modes), ["|S21|", "|S11|", "|S22|", "|S33|"]);
    }

    #[test]
    fn filename_fallback_detects_the_old_syntax() {
        let (modes, group, _) = resolve_modes(None, "foo_S11_smith", 2);
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].kind, ModeKind::Smith);
        assert_eq!(modes[0].ports, Some((1, 1)));
        assert_eq!(group, ModeGroup::Smith);

        let (modes, _, _) = resolve_modes(None, "foo_magS11_dB", 2);
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].kind, ModeKind::MagDb);
        assert_eq!(modes[0].ports, Some((1, 1)));
    }

    #[test]
    fn attribute_wins_over_the_filename() {
        let (modes, group, _) = resolve_modes(Some("angS21"), "foo_S11_smith", 2);
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].kind, ModeKind::Ang);
        assert_eq!(group, ModeGroup::Ang);
    }

    fn pool_labels(modes: &[super::Mode]) -> Vec<String> {
        modes.iter().map(|mode| mode.label()).collect()
    }
}
