// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! `xtask`: repository automation and verification.
//!
//! M0 surface: `verify` checks that the repository invariants documented in
//! `AGENTS.md` actually hold (toolchain pin, licenses, provenance registry,
//! admission registry, determinism). Later milestones add fixture import and the
//! parity comparator.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use echan::Viewport;
use echan::{RenderRequest, RenderTarget, Renderer, capabilities};
use echan_model::Theme;

mod compare;

const REQUIRED_FILES: &[&str] = &[
    "Cargo.toml",
    "rust-toolchain.toml",
    "README.md",
    "AGENTS.md",
    "LICENSE-MIT",
    "tools/upstreams/REPOS.lock.json",
];

const VALID_STATUSES: &[&str] = &["admitted", "partial", "diagnostic-only", "not-admitted"];

const VALID_PHASES: &[&str] = &["P0", "P1", "P2", "-"];

#[derive(Parser)]
#[command(name = "xtask", about = "Repository automation for echan")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check repository invariants.
    Verify {
        /// Treat warnings as failures and require every M0 artifact to exist.
        #[arg(long)]
        strict: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Verify { strict } => {
            let mut report = Report::default();
            check_required_files(strict, &mut report);
            check_provenance(&mut report);
            check_admission_registry(&mut report);
            check_determinism(&mut report);
            check_raster(&mut report);
            check_fixtures(strict, &mut report);
            report.print();
            if report.failures > 0 || (strict && report.warnings > 0) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}

#[derive(Default)]
struct Report {
    checks: usize,
    failures: usize,
    warnings: usize,
}

impl Report {
    fn ok(&mut self, message: impl AsRef<str>) {
        self.checks += 1;
        println!("ok    {}", message.as_ref());
    }

    fn warn(&mut self, message: impl AsRef<str>) {
        self.checks += 1;
        self.warnings += 1;
        println!("warn  {}", message.as_ref());
    }

    fn fail(&mut self, message: impl AsRef<str>) {
        self.checks += 1;
        self.failures += 1;
        println!("FAIL  {}", message.as_ref());
    }

    fn print(&self) {
        println!(
            "\n{} checks: {} failed, {} warnings",
            self.checks, self.failures, self.warnings
        );
    }
}

fn check_required_files(strict: bool, report: &mut Report) {
    for relative in REQUIRED_FILES {
        let path = Path::new(relative);
        if path.is_file() {
            report.ok(format!("{relative} exists"));
        } else {
            let message = format!("{relative} is missing");
            if strict {
                report.fail(message);
            } else {
                report.warn(message);
            }
        }
    }
}

fn check_provenance(report: &mut Report) {
    let path = PathBuf::from("tools/upstreams/REPOS.lock.json");
    let Ok(text) = fs::read_to_string(&path) else {
        report.fail("provenance registry is unreadable");
        return;
    };
    let Ok(document) = serde_json::from_str::<serde_json::Value>(&text) else {
        report.fail("provenance registry is not valid JSON");
        return;
    };

    let echarts_version = document
        .get("echarts")
        .and_then(|entry| entry.get("version"))
        .and_then(|version| version.as_str());
    match echarts_version {
        Some("6.0.0") => report.ok("baseline is pinned to ECharts 6.0.0"),
        Some(other) => report.fail(format!("baseline is {other}, expected 6.0.0")),
        None => report.fail("provenance registry has no `echarts.version`"),
    }
}

fn check_admission_registry(report: &mut Report) {
    let mut seen = std::collections::BTreeSet::new();
    let mut healthy = true;

    for capability in capabilities() {
        if !seen.insert(capability.feature) {
            healthy = false;
            report.fail(format!("duplicate capability `{}`", capability.feature));
        }
        if !VALID_STATUSES.contains(&capability.status) {
            healthy = false;
            report.fail(format!(
                "capability `{}` has unknown status `{}`",
                capability.feature, capability.status
            ));
        }
        if !VALID_PHASES.contains(&capability.phase) {
            healthy = false;
            report.fail(format!(
                "capability `{}` has unknown phase `{}`",
                capability.feature, capability.phase
            ));
        }
        if matches!(capability.status, "admitted" | "partial") && capability.phase == "-" {
            healthy = false;
            report.fail(format!(
                "capability `{}` is {} but has no phase",
                capability.feature, capability.status
            ));
        }
    }

    if healthy {
        report.ok(format!(
            "admission registry is consistent ({} entries)",
            seen.len()
        ));
    }
}

fn check_determinism(report: &mut Report) {
    let renderer = Renderer::new(Theme::deck_dark());
    let request = RenderRequest::new(
        r#"{"backgroundColor":"transparent","series":[{"type":"line","data":[1,2,3]}]}"#,
    )
    .with_viewport(Viewport::new(320.0, 200.0));

    match (renderer.render(&request), renderer.render(&request)) {
        (Ok(first), Ok(second)) if first.data == second.data => {
            report.ok("double render is byte-identical");
        }
        (Ok(_), Ok(_)) => report.fail("double render differs"),
        (first, second) => report.fail(format!(
            "sample render failed: {:?} / {:?}",
            first.err(),
            second.err()
        )),
    }
}

fn check_raster(report: &mut Report) {
    let renderer = Renderer::new(Theme::deck_dark());
    let request = RenderRequest::new(
        r#"{"backgroundColor":"transparent","series":[{"type":"line","data":[1,2,3]}]}"#,
    )
    .with_viewport(Viewport::new(160.0, 120.0))
    .with_target(RenderTarget::Png);

    match (renderer.render(&request), renderer.render(&request)) {
        (Ok(first), Ok(second))
            if first.data == second.data && first.data.starts_with(b"\x89PNG\r\n\x1a\n") =>
        {
            report.ok("raster double render is byte-identical");
        }
        (Ok(_), Ok(_)) => report.fail("raster double render differs"),
        (first, second) => report.fail(format!(
            "sample raster failed: {:?} / {:?}",
            first.err(),
            second.err()
        )),
    }
}

fn check_fixtures(strict: bool, report: &mut Report) {
    let root = Path::new("fixtures");
    let mut manifests: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path().join("manifest.json");
            if path.is_file() {
                manifests.push(path);
            }
        }
    }
    manifests.sort();
    if manifests.is_empty() {
        let message = "no fixture manifest found under fixtures/".to_string();
        if strict {
            report.fail(message);
        } else {
            report.warn(message);
        }
        return;
    }

    // D15: structural comparison with a narrow per-attribute tolerance. Pixel
    // diffs stay diagnostic-only and never gate the build.
    for path in &manifests {
        let label = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("fixtures");
        match compare::compare_manifest(path, 2.0) {
            Ok(summary) if summary.ok() => report.ok(format!(
                "{} {label} fixtures match the ECharts 6.0.0 reference within 2px",
                summary.fixtures
            )),
            Ok(summary) => {
                let message = format!(
                    "{} of {} {label} fixtures differ: {}",
                    summary.errors.len(),
                    summary.fixtures,
                    summary.errors.join("; ")
                );
                if strict {
                    report.fail(message);
                } else {
                    report.warn(message);
                }
            }
            Err(error) => report.fail(error),
        }
    }
}
