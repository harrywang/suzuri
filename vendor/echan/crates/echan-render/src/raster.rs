// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Deterministic raster output: PNG and JPEG.
//!
//! SVG stays the canonical vector output and the correctness reference; the
//! raster targets render that exact document with `resvg`, so a raster image can
//! never disagree with the vector geometry. Text uses the two bundled Liberation
//! Sans faces and never the host font database (D14), so the same option document
//! yields the same pixels on every machine.
//!
//! The backend choice and its residuals are recorded in
//! `docs/rendering/raster-backend.md`.

use crate::painter::PainterError;

/// Bundled regular face (Liberation Sans, SIL OFL 1.1). See `assets/fonts/`.
const FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/LiberationSans-Regular.ttf");
/// Bundled bold face, used by titles (`title.textStyle.fontWeight: bold`).
const FONT_BOLD: &[u8] = include_bytes!("../../../assets/fonts/LiberationSans-Bold.ttf");

/// Family name of the bundled faces. The SVG painter names the generic
/// `sans-serif` family, which maps here; a document without `font-family` also
/// resolves here, so raster output does not depend on host fonts.
const FONT_FAMILY: &str = "Liberation Sans";

/// Hard bound on one raster side, mirroring the resource limits in `echan-core`.
const MAX_RASTER_SIDE: f64 = 8192.0;
/// Hard bound on the pixel count (32 Mi pixels ≈ 128 MiB of RGBA).
const MAX_RASTER_PIXELS: f64 = 33_554_432.0;

/// Raster geometry and encoding knobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterOptions {
    /// Device pixel ratio: `2.0` doubles the pixel grid (and the file size).
    pub scale: f64,
    /// JPEG quality, `1..=100`.
    pub jpeg_quality: u8,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            jpeg_quality: 90,
        }
    }
}

impl RasterOptions {
    fn validate(&self) -> Result<(), PainterError> {
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err(PainterError::new(format!(
                "invalid raster scale {}; expected a positive factor",
                self.scale
            )));
        }
        if self.scale > 16.0 {
            return Err(PainterError::new(format!(
                "raster scale {} exceeds the supported maximum of 16",
                self.scale
            )));
        }
        if !(1..=100).contains(&self.jpeg_quality) {
            return Err(PainterError::new(format!(
                "invalid JPEG quality {}; expected 1..=100",
                self.jpeg_quality
            )));
        }
        Ok(())
    }
}

/// Render the canonical SVG to PNG bytes (RGBA, transparent where the document
/// is transparent).
pub fn rasterize_png(svg: &str, options: RasterOptions) -> Result<Vec<u8>, PainterError> {
    let pixmap = render(svg, options)?;
    pixmap
        .encode_png()
        .map_err(|error| PainterError::new(format!("PNG encoding failed: {error}")))
}

/// Render the canonical SVG to JPEG bytes.
///
/// JPEG has no alpha channel, so transparent pixels are composited over
/// `flatten` (the CLI passes white, the conventional JPEG background).
pub fn rasterize_jpeg(
    svg: &str,
    options: RasterOptions,
    flatten: [u8; 3],
) -> Result<Vec<u8>, PainterError> {
    let pixmap = render(svg, options)?;
    let rgb = flatten_rgb(&pixmap, flatten);
    let mut bytes = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut bytes, options.jpeg_quality);
    encoder
        .encode(
            &rgb,
            pixmap.width() as u16,
            pixmap.height() as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .map_err(|error| PainterError::new(format!("JPEG encoding failed: {error}")))?;
    Ok(bytes)
}

fn render(svg: &str, options: RasterOptions) -> Result<tiny_skia::Pixmap, PainterError> {
    options.validate()?;

    let mut usvg_options = usvg::Options {
        font_family: FONT_FAMILY.to_string(),
        ..usvg::Options::default()
    };
    {
        let fontdb = usvg_options.fontdb_mut();
        fontdb.load_font_data(FONT_REGULAR.to_vec());
        fontdb.load_font_data(FONT_BOLD.to_vec());
        // The SVG painter names `sans-serif`; map every generic family onto the
        // bundled face so a document can never resolve a host font.
        fontdb.set_sans_serif_family(FONT_FAMILY);
        fontdb.set_serif_family(FONT_FAMILY);
        fontdb.set_monospace_family(FONT_FAMILY);
        fontdb.set_cursive_family(FONT_FAMILY);
        fontdb.set_fantasy_family(FONT_FAMILY);
    }

    let tree = usvg::Tree::from_str(svg, &usvg_options).map_err(|error| {
        PainterError::new(format!("cannot parse the SVG for rasterization: {error}"))
    })?;

    let size = tree.size();
    let width = (f64::from(size.width()) * options.scale).round();
    let height = (f64::from(size.height()) * options.scale).round();
    if width < 1.0 || height < 1.0 {
        return Err(PainterError::new(format!(
            "raster viewport {}x{} is empty",
            size.width(),
            size.height()
        )));
    }
    if width > MAX_RASTER_SIDE || height > MAX_RASTER_SIDE || width * height > MAX_RASTER_PIXELS {
        return Err(PainterError::new(format!(
            "raster viewport {width}x{height} exceeds the supported maximum of \
             {MAX_RASTER_SIDE} px per side and {MAX_RASTER_PIXELS} pixels"
        )));
    }

    let mut pixmap = tiny_skia::Pixmap::new(width as u32, height as u32).ok_or_else(|| {
        PainterError::new(format!("cannot allocate a {width}x{height} raster buffer"))
    })?;
    let scale = options.scale as f32;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

fn flatten_rgb(pixmap: &tiny_skia::Pixmap, background: [u8; 3]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(pixmap.pixels().len() * 3);
    for pixel in pixmap.pixels() {
        let colour = pixel.demultiply();
        let alpha = u32::from(colour.alpha());
        let inverse = 255 - alpha;
        for (channel, source) in
            background
                .iter()
                .zip([colour.red(), colour.green(), colour.blue()])
        {
            let blended = (u32::from(*channel) * inverse + u32::from(source) * alpha + 127) / 255;
            rgb.push(blended as u8);
        }
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20" viewBox="0 0 40 20">
  <rect x="0" y="0" width="20" height="20" fill="#ff0000"/>
  <text x="20" y="10" font-size="10" dominant-baseline="central">Hi</text>
</svg>"##;

    fn png_size(bytes: &[u8]) -> (u32, u32) {
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        (width, height)
    }

    #[test]
    fn png_matches_the_document_size() {
        let bytes = rasterize_png(SAMPLE, RasterOptions::default()).expect("PNG");
        assert_eq!(png_size(&bytes), (40, 20));
    }

    #[test]
    fn scale_multiplies_the_pixel_grid() {
        let bytes = rasterize_png(
            SAMPLE,
            RasterOptions {
                scale: 2.0,
                ..RasterOptions::default()
            },
        )
        .expect("PNG");
        assert_eq!(png_size(&bytes), (80, 40));
    }

    #[test]
    fn raster_is_deterministic() {
        let first = rasterize_png(SAMPLE, RasterOptions::default()).expect("PNG");
        let second = rasterize_png(SAMPLE, RasterOptions::default()).expect("PNG");
        assert_eq!(first, second);
    }

    #[test]
    fn jpeg_starts_with_the_soi_marker() {
        let bytes =
            rasterize_jpeg(SAMPLE, RasterOptions::default(), [255, 255, 255]).expect("JPEG");
        assert_eq!(&bytes[..2], b"\xff\xd8", "JPEG SOI");
        assert_eq!(&bytes[bytes.len() - 2..], b"\xff\xd9", "JPEG EOI");
    }

    #[test]
    fn rejects_an_invalid_scale() {
        let error = rasterize_png(
            SAMPLE,
            RasterOptions {
                scale: 0.0,
                ..RasterOptions::default()
            },
        )
        .expect_err("a zero scale must fail");
        assert!(error.to_string().contains("raster scale"));
    }

    #[test]
    fn rejects_a_viewport_over_the_bound() {
        let huge = r#"<svg xmlns="http://www.w3.org/2000/svg" width="9000" height="10" viewBox="0 0 9000 10"/>"#;
        let error = rasterize_png(huge, RasterOptions::default()).expect_err("too wide");
        assert!(error.to_string().contains("supported maximum"));
    }
}
