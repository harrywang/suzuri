# Bundled fonts

Deterministic text rasterization (D14). The raster backend never reads host
fonts; these two faces are compiled into `echan-render` with `include_bytes!`.

| File | Face | Source | SHA-256 |
|------|------|--------|---------|
| `LiberationSans-Regular.ttf` | Liberation Sans Regular | `fonts-liberation` 2.1.5 (`/usr/share/fonts/truetype/liberation/`) | `4659bc0c58c5028dd488ec928d41d9265db43d9b669fc14ca8b0832daca7b144` |
| `LiberationSans-Bold.ttf` | Liberation Sans Bold | `fonts-liberation` 2.1.5 | `3973aa5054fb467dd5627245d3dc82e37bf16fe075756156a570455871351582` |

Liberation Sans is metrically compatible with Arial, which is the family the
zrender `DEFAULT_TEXT_WIDTH_MAP` advances describe, so rasterized text stays
close to the measured SVG layout.

License: SIL Open Font License 1.1 (`LICENSE-OFL-1.1.txt`), digitized data
copyright 2010 Google Corporation (Arimo), font copyright 2012 Red Hat, Inc.
The fonts are redistributed unmodified; the reserved names are not used by
`echan`.
