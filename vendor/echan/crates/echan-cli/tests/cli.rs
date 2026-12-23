// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! End-to-end tests for the `echan-cli` binary.
//!
//! These exercise the real process boundary: option files, Markdown documents,
//! and stdin in; SVG and diagnostics out. The chart fixtures stay minimal so the
//! suite doubles as a smoke test for the deck corpus.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_echan-cli")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p0")
        .join(name)
}

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("echan-cli-test-{}-{name}", std::process::id()))
}

fn temp_option(name: &str, json: &str) -> PathBuf {
    let path = temp_path(name);
    std::fs::write(&path, json).expect("write temporary option");
    path
}

#[test]
fn renders_the_deck_fixture_deterministically() {
    let first = temp_path("deck-first.svg");
    let second = temp_path("deck-second.svg");
    for output in [&first, &second] {
        let result = Command::new(binary())
            .arg("render")
            .arg(fixture("deck-slides-echarts-json.json"))
            .args(["--theme", "deck-dark", "--width", "800", "--height", "500"])
            .arg("--output")
            .arg(output)
            .output()
            .expect("run echan-cli");
        assert!(
            result.status.success(),
            "render failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    let first_svg = std::fs::read_to_string(&first).expect("first SVG exists");
    let second_svg = std::fs::read_to_string(&second).expect("second SVG exists");
    assert!(first_svg.starts_with("<svg"));
    assert!(first_svg.contains("viewBox=\"0 0 800 500\""));
    assert!(first_svg.contains(">22:00</text>"));
    assert_eq!(
        first_svg, second_svg,
        "identical input must be byte-identical"
    );

    let _ = std::fs::remove_file(first);
    let _ = std::fs::remove_file(second);
}

#[test]
fn reads_stdin_and_writes_stdout() {
    let mut child = Command::new(binary())
        .args(["render", "-", "--output", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn echan-cli");
    child
        .stdin
        .as_mut()
        .expect("stdin pipe")
        .write_all(
            br#"{"xAxis":{"type":"category","data":["a","b"]},"yAxis":{"type":"value"},"series":[{"type":"line","data":[1,2]}]}"#,
        )
        .expect("write option to stdin");

    let output = child.wait_with_output().expect("wait for echan-cli");
    assert!(
        output.status.success(),
        "render failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("<svg"));
}

#[test]
fn lint_reports_the_json_path_of_a_javascript_formatter() {
    let option = temp_option(
        "js-formatter.json",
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

    let output = Command::new(binary())
        .arg("lint")
        .arg(&option)
        .args(["--format", "json"])
        .output()
        .expect("run echan-cli lint");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "lint should keep the file renderable: {diagnostics}"
    );
    assert!(
        diagnostics.contains("js-formatter-rejected"),
        "{diagnostics}"
    );
    assert!(
        diagnostics.contains("$.xAxis.axisLabel.formatter"),
        "{diagnostics}"
    );

    let _ = std::fs::remove_file(option);
}

#[test]
fn strict_turns_a_warning_into_a_failure() {
    let option = temp_option("unknown-key.json", r#"{"series":[],"mystery":1}"#);
    let output_path = temp_path("strict.svg");

    let output = Command::new(binary())
        .arg("render")
        .arg(&option)
        .arg("--strict")
        .arg("--output")
        .arg(&output_path)
        .output()
        .expect("run echan-cli render --strict");
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown-key"));

    let _ = std::fs::remove_file(option);
    let _ = std::fs::remove_file(output_path);
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    (
        u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
        u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
    )
}

#[test]
fn renders_png_and_jpeg_with_format_defaults() {
    let png_path = temp_path("format.png");
    let result = Command::new(binary())
        .arg("render")
        .arg(fixture("line-category.json"))
        .args(["--format", "png", "--output"])
        .arg(&png_path)
        .output()
        .expect("run echan-cli");
    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let png = std::fs::read(&png_path).expect("PNG exists");
    assert_eq!(png_size(&png), (1280, 720), "raster default viewport");

    let jpeg_path = temp_path("format.jpg");
    let result = Command::new(binary())
        .arg("render")
        .arg(fixture("line-category.json"))
        .args(["--format", "jpeg", "--output"])
        .arg(&jpeg_path)
        .output()
        .expect("run echan-cli");
    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let jpeg = std::fs::read(&jpeg_path).expect("JPEG exists");
    assert_eq!(&jpeg[..2], b"\xff\xd8");

    let _ = std::fs::remove_file(png_path);
    let _ = std::fs::remove_file(jpeg_path);
}

#[test]
fn scale_multiplies_the_raster_grid() {
    let path = temp_path("scaled.png");
    let result = Command::new(binary())
        .arg("render")
        .arg(fixture("line-category.json"))
        .args([
            "--format", "png", "--width", "400", "--height", "300", "--scale", "2", "--output",
        ])
        .arg(&path)
        .output()
        .expect("run echan-cli");
    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let png = std::fs::read(&path).expect("PNG exists");
    assert_eq!(png_size(&png), (800, 600));
    let _ = std::fs::remove_file(path);
}

#[test]
fn raster_output_is_deterministic() {
    let first = temp_path("raster-first.png");
    let second = temp_path("raster-second.png");
    for output in [&first, &second] {
        let result = Command::new(binary())
            .arg("render")
            .arg(fixture("deck-slides-echarts-json.json"))
            .args(["--theme", "deck-dark", "--format", "png", "--output"])
            .arg(output)
            .output()
            .expect("run echan-cli");
        assert!(
            result.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let first = std::fs::read(&first).expect("first PNG");
    let second = std::fs::read(&second).expect("second PNG");
    assert_eq!(first, second, "identical input must be byte-identical");
}

fn source_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/sources")
        .join(name)
}

#[test]
fn renders_one_block_of_a_markdown_document() {
    let block_svg = temp_path("block.svg");
    let direct_svg = temp_path("direct.svg");
    for (input, extra, output) in [
        (
            source_fixture("external.md"),
            vec!["--block", "0"],
            &block_svg,
        ),
        (
            source_fixture("assets/line.json"),
            vec!["--width", "800", "--height", "500"],
            &direct_svg,
        ),
    ] {
        let mut command = Command::new(binary());
        command
            .arg("render")
            .arg(input)
            .args(extra)
            .arg("--output")
            .arg(output);
        let result = command.output().expect("run echan-cli");
        assert!(
            result.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let block = std::fs::read_to_string(&block_svg).expect("block SVG");
    let direct = std::fs::read_to_string(&direct_svg).expect("direct SVG");
    assert!(block.starts_with("<svg"));
    assert_eq!(block, direct, "a document block must match its option file");
    let _ = std::fs::remove_file(block_svg);
    let _ = std::fs::remove_file(direct_svg);
}

#[test]
fn block_requires_a_markdown_document() {
    let result = Command::new(binary())
        .arg("render")
        .arg(fixture("line-category.json"))
        .args(["--block", "0"])
        .output()
        .expect("run echan-cli");
    assert_eq!(result.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("requires a Markdown document"), "{stderr}");
}
