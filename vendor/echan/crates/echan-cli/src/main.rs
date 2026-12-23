// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! `echan-cli`: render, lint, and inspect ECharts option documents.
//!
//! The command shape mirrors `merman-cli`: `render`, `batch` (later), `lint`,
//! `capabilities`, `version`, `completion`. Rendering reads its input, writes its
//! explicit output path, and nothing else.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use echan::Viewport;
use echan::{RenderRequest, RenderTarget, Renderer, capabilities};
use echan_model::{Diagnostic, Severity, Theme};
use serde_json::json;

mod blocks;

use blocks::{
    block_output_path, describe_source, document_extensions, is_document, load_document,
    missing_block_message, select_block,
};

#[derive(Parser)]
#[command(
    name = "echan-cli",
    about = "Render Apache ECharts 6.0.0 option documents without a browser",
    disable_version_flag = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render one option document to SVG.
    Render(RenderArgs),
    /// Validate one option document and report its diagnostics.
    Lint(LintArgs),
    /// List the `::: {.echarts}` blocks in a Markdown document.
    Blocks(BlocksArgs),
    /// Print the admission registry.
    Capabilities {
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the tool version and the pinned ECharts baseline.
    Version,
    /// Generate a shell completion script.
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OutputFormat {
    Svg,
    Png,
    Jpeg,
}

#[derive(Clone, Copy, ValueEnum)]
enum DiagnosticsFormat {
    Plain,
    Json,
}

#[derive(Clone, Copy, ValueEnum)]
enum BlocksFormat {
    Plain,
    Json,
}

#[derive(Args)]
struct BlocksArgs {
    /// Markdown document to scan (`.md`, `.markdown`, `.mdown`, `.mkd`, `.qmd`).
    input: PathBuf,
    /// Listing format.
    #[arg(long, value_enum, default_value = "plain")]
    format: BlocksFormat,
}

#[derive(Args)]
struct RenderArgs {
    /// Option document (strict JSON) or Markdown document, or `-` for stdin.
    input: PathBuf,
    /// Render block N of a Markdown document instead of a JSON file.
    #[arg(long)]
    block: Option<usize>,
    /// Output path, or `-` for stdout. Defaults to the input path with the
    /// extension of the chosen format.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Output format.
    #[arg(long, value_enum, default_value = "svg")]
    format: OutputFormat,
    /// Viewport width in CSS pixels (default 800 for SVG, 1280 for raster).
    #[arg(long)]
    width: Option<f64>,
    /// Viewport height in CSS pixels (default 600 for SVG, 720 for raster).
    #[arg(long)]
    height: Option<f64>,
    /// Raster device pixel ratio (ignored for SVG).
    #[arg(long, default_value_t = 1.0)]
    scale: f64,
    /// Theme preset: `light`, `dark`, or `deck-dark`.
    #[arg(long, default_value = "light")]
    theme: String,
    /// Override the canvas background (`transparent` keeps it transparent).
    #[arg(long)]
    background: Option<String>,
    /// Diagnostics format.
    #[arg(long, value_enum, default_value = "plain")]
    diagnostics: DiagnosticsFormat,
    /// Legacy alias for `--diagnostics json`.
    #[arg(long, hide = true)]
    json_diagnostics: bool,
    /// Treat warnings as errors.
    #[arg(long)]
    strict: bool,
    /// Deterministic clock for time axes (accepted; time axes are P1).
    #[arg(long)]
    fixed_unix_millis: Option<i64>,
    /// Local offset for time axes (accepted; time axes are P1).
    #[arg(long)]
    fixed_local_offset_minutes: Option<i32>,
}

#[derive(Args)]
struct LintArgs {
    /// Option document (strict JSON) or Markdown document, or `-` for stdin.
    input: PathBuf,
    /// Lint block N of a Markdown document instead of a JSON file.
    #[arg(long)]
    block: Option<usize>,
    /// Diagnostics format.
    #[arg(long, value_enum, default_value = "plain")]
    format: DiagnosticsFormat,
    /// Legacy alias for `--format json`.
    #[arg(long, hide = true)]
    json: bool,
    /// Treat warnings as errors.
    #[arg(long)]
    strict: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(command: Command) -> Result<ExitCode, String> {
    match command {
        Command::Render(args) => render(args),
        Command::Lint(args) => lint(args),
        Command::Blocks(args) => blocks(args),
        Command::Capabilities { json: as_json } => {
            if as_json {
                let entries: Vec<_> = capabilities()
                    .iter()
                    .map(|capability| {
                        json!({
                            "feature": capability.feature,
                            "status": capability.status,
                            "phase": capability.phase,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&entries)
                        .map_err(|error| format!("cannot serialize capabilities: {error}"))?
                );
            } else {
                for capability in capabilities() {
                    println!(
                        "{:<40} {:<18} {}",
                        capability.feature, capability.status, capability.phase
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Version => {
            println!("echan-cli {}", env!("CARGO_PKG_VERSION"));
            println!("baseline: Apache ECharts 6.0.0 (zrender 6.0.0, tslib 2.3.0)");
            Ok(ExitCode::SUCCESS)
        }
        Command::Completion { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "echan-cli",
                &mut std::io::stdout(),
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn read_input(path: &PathBuf) -> Result<String, String> {
    if path.as_os_str() == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| format!("cannot read stdin: {error}"))?;
        Ok(text)
    } else {
        fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
    }
}

fn resolve_theme(name: &str) -> Result<Theme, String> {
    Theme::by_name(name)
        .ok_or_else(|| format!("unknown theme `{name}`; expected `light`, `dark`, or `deck-dark`"))
}

fn document_required(input: &Path) -> String {
    format!(
        "`--block` requires a Markdown document ({}); {} is not one",
        document_extensions(),
        input.display()
    )
}

fn render(args: RenderArgs) -> Result<ExitCode, String> {
    let target = match args.format {
        OutputFormat::Svg => RenderTarget::Svg,
        OutputFormat::Png => RenderTarget::Png,
        OutputFormat::Jpeg => RenderTarget::Jpeg,
    };
    let mut theme = resolve_theme(&args.theme)?;
    if let Some(background) = &args.background {
        theme.background = background.clone();
    }
    let format = if args.json_diagnostics {
        DiagnosticsFormat::Json
    } else {
        args.diagnostics
    };

    if args.block.is_some() || is_document(&args.input) {
        if !is_document(&args.input) {
            return Err(document_required(&args.input));
        }
        return render_document(&args, target, theme, format);
    }

    // README §9.1: SVG defaults to 800x600, raster to 1280x720.
    let (default_width, default_height) = match target {
        RenderTarget::Svg => (800.0, 600.0),
        _ => (1280.0, 720.0),
    };
    let viewport = Viewport::new(
        args.width.unwrap_or(default_width),
        args.height.unwrap_or(default_height),
    );
    let option_json = read_input(&args.input)?;
    let destination = match &args.output {
        Some(path) if path.as_os_str() == "-" => None,
        Some(path) => Some(path.clone()),
        None if args.input.as_os_str() == "-" => None,
        None => Some(args.input.with_extension(target.extension())),
    };
    emit(
        &option_json,
        viewport,
        target,
        args.scale,
        theme,
        destination.as_deref(),
        None,
        format,
        args.strict,
    )
}

fn render_document(
    args: &RenderArgs,
    target: RenderTarget,
    theme: Theme,
    format: DiagnosticsFormat,
) -> Result<ExitCode, String> {
    if args.input.as_os_str() == "-" {
        return Err(
            "a Markdown document cannot be read from stdin; pass a document path".to_string(),
        );
    }
    let text = read_input(&args.input)?;
    let scan = load_document(&args.input, &text)?;
    let index = match args.block {
        Some(index) => index,
        None => return Err(missing_block_message(&args.input, scan.entries.len())),
    };
    let prefix = Some(args.input.as_path());

    report_with_prefix(&scan.diagnostics, format, prefix)?;
    let entry = select_block(scan.entries, index)?;
    let loaded = match entry.loaded {
        Ok(loaded) => loaded,
        Err(diagnostics) => {
            report_with_prefix(&diagnostics, format, prefix)?;
            return Ok(ExitCode::FAILURE);
        }
    };
    report_with_prefix(&loaded.diagnostics, format, prefix)?;

    let viewport = Viewport::new(
        args.width.unwrap_or(loaded.spec.width as f64),
        args.height.unwrap_or(loaded.spec.height as f64),
    );
    let destination = match &args.output {
        Some(path) if path.as_os_str() == "-" => None,
        Some(path) => Some(path.clone()),
        None => Some(block_output_path(&args.input, index, target.extension())),
    };
    emit(
        &loaded.option_json,
        viewport,
        target,
        args.scale,
        theme,
        destination.as_deref(),
        prefix,
        format,
        args.strict,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit(
    option_json: &str,
    viewport: Viewport,
    target: RenderTarget,
    scale: f64,
    theme: Theme,
    destination: Option<&Path>,
    prefix: Option<&Path>,
    format: DiagnosticsFormat,
    strict: bool,
) -> Result<ExitCode, String> {
    let renderer = Renderer::new(theme);
    let request = RenderRequest::new(option_json)
        .with_viewport(viewport)
        .with_target(target)
        .with_scale(scale);

    match renderer.render(&request) {
        Ok(output) => {
            report_with_prefix(&output.diagnostics, format, prefix)?;
            let warnings = output
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity == Severity::Warning)
                .count();
            match destination {
                Some(path) => fs::write(path, &output.data)
                    .map_err(|error| format!("cannot write {}: {error}", path.display()))?,
                None => write_stdout(&output.data)?,
            }
            if strict && warnings > 0 {
                Ok(ExitCode::FAILURE)
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        Err(error) => {
            eprintln!("error: {error}");
            Ok(ExitCode::FAILURE)
        }
    }
}

fn write_stdout(data: &[u8]) -> Result<(), String> {
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(data)
        .and_then(|()| stdout.flush())
        .map_err(|error| format!("cannot write stdout: {error}"))
}

fn blocks(args: BlocksArgs) -> Result<ExitCode, String> {
    if !is_document(&args.input) {
        return Err(format!(
            "`blocks` expects a Markdown document ({}); {} is not one",
            document_extensions(),
            args.input.display()
        ));
    }
    let text = read_input(&args.input)?;
    let scan = load_document(&args.input, &text)?;
    report_with_prefix(
        &scan.diagnostics,
        DiagnosticsFormat::Plain,
        Some(&args.input),
    )?;

    match args.format {
        BlocksFormat::Plain => {
            for (index, entry) in scan.entries.iter().enumerate() {
                println!(
                    "{index}\tline {}\t{}\t{}x{}\tdiagnostics={}",
                    entry.block.line,
                    describe_source(&entry.block),
                    entry.block.spec.width,
                    entry.block.spec.height,
                    scan.diagnostics_for(entry).len()
                );
            }
        }
        BlocksFormat::Json => {
            let entries: Vec<_> = scan
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let attributes = &entry.block.attributes;
                    let values: std::collections::BTreeMap<_, _> = attributes
                        .iter()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect();
                    json!({
                        "index": index,
                        "line": entry.block.line,
                        "width": entry.block.spec.width,
                        "height": entry.block.spec.height,
                        "attributes": {
                            "classes": attributes.classes(),
                            "id": attributes.id(),
                            "values": values,
                        },
                        "source": describe_source(&entry.block),
                        "diagnostics": scan.diagnostics_for(entry).len(),
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&entries)
                    .map_err(|error| format!("cannot serialize blocks: {error}"))?
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn lint(args: LintArgs) -> Result<ExitCode, String> {
    let format = if args.json {
        DiagnosticsFormat::Json
    } else {
        args.format
    };

    if args.block.is_some() || is_document(&args.input) {
        if !is_document(&args.input) {
            return Err(document_required(&args.input));
        }
        return lint_document(&args, format);
    }

    let option_json = read_input(&args.input)?;
    lint_option(&option_json, None, format, args.strict)
}

fn lint_document(args: &LintArgs, format: DiagnosticsFormat) -> Result<ExitCode, String> {
    if args.input.as_os_str() == "-" {
        return Err(
            "a Markdown document cannot be read from stdin; pass a document path".to_string(),
        );
    }
    let text = read_input(&args.input)?;
    let scan = load_document(&args.input, &text)?;
    let index = match args.block {
        Some(index) => index,
        None => return Err(missing_block_message(&args.input, scan.entries.len())),
    };
    let prefix = Some(args.input.as_path());

    report_with_prefix(&scan.diagnostics, format, prefix)?;
    let entry = select_block(scan.entries, index)?;
    let loaded = match entry.loaded {
        Ok(loaded) => loaded,
        Err(diagnostics) => {
            report_with_prefix(&diagnostics, format, prefix)?;
            return Ok(ExitCode::FAILURE);
        }
    };
    report_with_prefix(&loaded.diagnostics, format, prefix)?;
    lint_option(&loaded.option_json, prefix, format, args.strict)
}

fn lint_option(
    option_json: &str,
    prefix: Option<&Path>,
    format: DiagnosticsFormat,
    strict: bool,
) -> Result<ExitCode, String> {
    let renderer = Renderer::new(Theme::light());
    let control = echan_model::OperationControl::default();

    match renderer.lint(option_json, &control) {
        Ok(diagnostics) => {
            report_with_prefix(&diagnostics, format, prefix)?;
            let has_warning = diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Warning);
            if strict && has_warning {
                Ok(ExitCode::FAILURE)
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        Err(error) => {
            eprintln!("error: {error}");
            Ok(ExitCode::FAILURE)
        }
    }
}

fn report_with_prefix(
    diagnostics: &[Diagnostic],
    format: DiagnosticsFormat,
    prefix: Option<&Path>,
) -> Result<(), String> {
    match format {
        DiagnosticsFormat::Plain => {
            for diagnostic in diagnostics {
                let phase = diagnostic.phase.map(|phase| phase.as_str()).unwrap_or("-");
                match prefix {
                    Some(file) => eprintln!(
                        "{}: {}: {}: {} ({}) [{}]",
                        file.display(),
                        diagnostic.path,
                        diagnostic.severity,
                        diagnostic.message,
                        phase,
                        diagnostic.code
                    ),
                    None => eprintln!(
                        "{}: {}: {} ({}) [{}]",
                        diagnostic.path,
                        diagnostic.severity,
                        diagnostic.message,
                        phase,
                        diagnostic.code
                    ),
                }
            }
        }
        DiagnosticsFormat::Json => {
            let file = prefix.map(|path| path.display().to_string());
            let entries: Vec<_> = diagnostics
                .iter()
                .map(|diagnostic| {
                    json!({
                        "file": file,
                        "code": diagnostic.code,
                        "severity": diagnostic.severity.as_str(),
                        "path": diagnostic.path,
                        "message": diagnostic.message,
                        "phase": diagnostic.phase.map(|phase| phase.as_str()),
                    })
                })
                .collect();
            eprintln!(
                "{}",
                serde_json::to_string_pretty(&entries)
                    .map_err(|error| format!("cannot serialize diagnostics: {error}"))?
            );
        }
    }
    Ok(())
}
