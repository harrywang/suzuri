// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Renders one option document through the Suzuri adapter, without Suzuri.
//!
//! ```sh
//! cargo run -p echan-suzuri --example render_block -- chart.json out.png
//! cargo run -p echan-suzuri --example render_block -- chart.json out.svg
//! ```
//!
//! This is the review path for the adapter: it exercises the same
//! `render_block` call the editor makes, then rasterizes the canonical SVG with
//! echan's own backend.

use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use echan::{OperationControl, RasterOptions, rasterize_png};
use echan_suzuri::{Appearance, BlockSpec, render_block};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        eprintln!("usage: render_block OPTION.json OUT.png|OUT.svg");
        return ExitCode::FAILURE;
    };
    let input = Path::new(&input);
    let output = Path::new(&output);

    let json = match fs::read_to_string(input) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("cannot read {}: {error}", input.display());
            return ExitCode::FAILURE;
        }
    };

    let block = match render_block(
        &json,
        BlockSpec::default(),
        Appearance::Light,
        &OperationControl::default(),
    ) {
        Ok(block) => block,
        Err(error) => {
            eprintln!("{}: {error}", input.display());
            return ExitCode::FAILURE;
        }
    };
    for diagnostic in &block.diagnostics {
        eprintln!("{}: {diagnostic}", input.display());
    }

    let bytes = if output.extension().and_then(|ext| ext.to_str()) == Some("svg") {
        block.svg.into_bytes()
    } else {
        match rasterize_png(&block.svg, RasterOptions::default()) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("cannot rasterize {}: {error}", output.display());
                return ExitCode::FAILURE;
            }
        }
    };
    if let Err(error) = fs::write(output, bytes) {
        eprintln!("cannot write {}: {error}", output.display());
        return ExitCode::FAILURE;
    }
    println!(
        "wrote {} ({}x{})",
        output.display(),
        block.width,
        block.height
    );
    ExitCode::SUCCESS
}
