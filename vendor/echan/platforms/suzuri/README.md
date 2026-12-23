# Suzuri adapter

`echan-suzuri` turns an ECharts option document into the canonical SVG that
Suzuri's markdown live preview rasterizes and paints. It is the first editor
integration (Path A, D12) and the shared piece the `::: {.echarts}` block
scanner and `echan-cli batch` reuse.

The crate is **GPUI-free**: it depends only on the `echan` facade and the
GPUI-free `echan-source` grammar, so it builds and tests without the editor.
Publishing waits on `echan` itself being published; today the host depends on it
by path. The host owns caching, rasterization, and painting.

## Block grammar

Two forms are accepted. A closed fenced code block whose language is `echarts`
(case-insensitive):

````markdown
```echarts 640x400
{"xAxis":{"type":"category","data":["A","B"]},
 "yAxis":{"type":"value"},
 "series":[{"type":"line","data":[1,2]}]}
```
````

| Info string | Canvas |
|-------------|--------|
| `echarts` | 800 × 500 |
| `echarts WxH` | `W × H`, when 320 ≤ W ≤ 4096 and 240 ≤ H ≤ 4096 |
| `echarts` with an out-of-range size | 800 × 500 |

Or a Pandoc fenced div with the `echarts` class, inline body or external
document:

````markdown
::: {.echarts width=800 height=500}
{"xAxis":{"type":"category","data":["A","B"]},
 "yAxis":{"type":"value"},
 "series":[{"type":"line","data":[1,2]}]}
:::

:::: {.echarts external="./assets/line.json"}
::::
````

The scanner (`scan_echarts_divs`) follows Pandoc: at least three colons, a
closer no shorter than its opener, nesting, attribute groups that span lines,
and no div fences inside ``` / `~~~` code blocks. It is deliberately strict in
one place: a three-colon closer does not close a four-colon block, so the
deck's `::::` / `:::` pairs cannot silently unbalance the stack. Non-chart divs
(`.bg-black`, `.notes`, …) still occupy the nesting stack.

`load_chart` resolves each block to strict JSON:

- **Inline** bodies are sliced from the scanned block and validated as JSON.
- **External** paths resolve relative to the Markdown document's directory,
  never the process working directory; absolute paths are used as-is. Files are
  capped at 8 MiB before reading.
- Typographic quotes (`“ ” ‘ ’`) are normalized to ASCII and a leading BOM is
  dropped; nothing else is rewritten.
- **No JavaScript.** A value that is not JSON, including an unquoted
  `function (v) { … }`, fails with `source.invalid-json` and the block does not
  render. A JavaScript formatter supplied as a JSON string is passed to
  `echan-core`, which rejects it with a JSON-path diagnostic and renders the
  supported subset; `{a}`/`{b}`/`{c}`/`{d}`/`{value}` placeholders stay admitted.
- `.sNp` (Touchstone) sources are parsed into an option document (Smith,
  polar, XY, stability factors, stability circles); `modes=` and `freq=` select
  what is plotted. Editing the data file needs a re-parse of the Markdown
  document, which the live preview does on the next edit.
- `.mdm` (IC-CAP) sources are parsed into an option document (XY, Smith, polar,
  RI, stability factors/circles, static histograms); `Report_Type=`, `x=`,
  `y=`, ranges and `freq=` select what is plotted. Editing the data file needs a
  re-parse of the Markdown document, which the live preview does on the next
  edit.
- `.gnu` (Gnuplot) sources are parsed into an option document, like `.sNp` and
  `.mdm` sources. Block attributes beyond `external` are ignored for `.gnu`,
  and external data paths resolve relative to the script. Editing the script
  or its data files needs a re-parse of the Markdown document, which the live
  preview does on the next edit.

`render_block` only sees the resulting option document, so the fence and div
paths share one render contract. Tooltips are accepted and ignored: the output
is a static snapshot, with no hover state and no `<script>`.

## Source diagnostics

| Code | Severity | Meaning |
|------|----------|---------|
| `source.div-unclosed` | warning | A chart div reaches EOF without a closer; the rest of the document is its body. |
| `source.div-attributes` | warning | The attribute group is malformed or not closed; no chart is produced. |
| `source.div-size` | info | A `width`/`height` value is not a usable pixel size; that dimension falls back to its default. |
| `source.file-not-found` | error | The external file cannot be opened. |
| `source.read-failed` | error | The external file cannot be read as UTF-8. |
| `source.too-large` | error | The external file exceeds the 8 MiB cap. |
| `source.invalid-json` | error | The body or file is not strict JSON (for example JavaScript). |
| `source.touchstone-ports` / `-empty` / `-json` | error | A Touchstone file has no usable port count, no complete row, or yields an unserializable document. |
| `source.touchstone-truncated` / `-non-finite` | warning | An incomplete tail row is dropped; a `nan`/`inf` row is skipped. |
| `source.modes` / `source.freq` / `source.stab-circles` | error | No usable plot mode, a missed `freq` selection, or only degenerate circles. |
| `source.mode-unknown` / `-ports` / `-port-range` / `-group` | warning | A plot mode is skipped, the rest of the chart renders. |
| `source.gnu-*` | error / warning | Gnuplot parse, unsupported, `using`/`every`, data, range, rows, empty, cap, histogram or serialization diagnostics (full table in `docs/rendering/blocks.md`). |
| `source.mdm-*` / `source.freq` | error / warning | IC-CAP parse, report type, column/expression, S-parameter, stability, circle or histogram diagnostics (full table in `docs/rendering/blocks.md`). |

Every diagnostic carries `block@{line}` as its path. Errors make the block
unrenderable; warnings let the host paint what it can.

## Rendering contract

`render_block(option_json, spec, appearance, control)` calls `Renderer::render`
once:

- **Theme.** `Appearance::Light` → `Theme::light()`, `Appearance::Dark` →
  `Theme::dark()`, then `background` is forced to `transparent` so the chart sits
  on the preview's own background. The slide-oriented `deck-dark` theme is not
  used here.
- **Limits.** `ResourceLimits::interactive()` (64 series, 10k points per series,
  100k total); the deck peaks at 34 series.
- **Cancellation.** The caller owns the `OperationControl` and sets the cancel
  flag when a block's content changes or it leaves the viewport. echan checks the
  control at operation boundaries (parse/validate), not inside layout; a late
  render finishes and the host discards its result.
- **Output.** The returned `RenderedBlock` carries the SVG string, the requested
  viewport, and the non-fatal diagnostics. The SVG is deterministic for the same
  input, theme, and flags.

## Preview behavior

The host paints the raster at the block's requested canvas size; a narrow pane
scrolls horizontally instead of shrinking the chart, so the fence defines the
layout. Rasterization uses Suzuri's smooth scale (2×), lowered when the canvas
would exceed a 16 Mi-pixel device budget (a 4096 × 4096 block would otherwise
allocate roughly 268 MiB). There is no background rendering of off-screen
blocks: every block in the parsed document is rendered when the document parses.

Only Suzuri's markdown **live preview** enables the option. The classic
`markdown_preview` pane still sets only `render_mermaid_diagrams`; wiring it is
follow-up work, not a regression.

## Diagnostics boundary

Warnings are returned in `RenderedBlock::diagnostics` and logged by the host;
they are not painted in v1. A malformed document or another fatal error becomes
`BlockError::Render`; the host then paints the diagnostic text (red, above a
blank line) followed by the fenced source, and a div whose `external` source
cannot be loaded paints its `source.*` diagnostic the same way. A block that
fails to render therefore never looks like a block that has not rendered yet.
There is no warning badge and no JSON-path → byte-range mapper yet; both belong
to the editor diagnostics surface and are deferred with the `:::` work.

## Theme and font residuals

- **Font metrics.** echan's SVG names `font-family="sans-serif"`; Suzuri maps the
  generic family to its bundled IBM Plex Sans, while echan's own PNG/JPEG path
  maps it to Liberation Sans. Layout uses echan's bundled deterministic metrics,
  so labels can differ by a few pixels when Suzuri paints the chart. This is an
  accepted residual, not a layout fork.
- **Two resvg versions.** echan rasterizes with usvg/resvg 0.50; Suzuri's
  `SvgRenderer` uses 0.51. Only the SVG string crosses the boundary, so both can
  coexist in one binary; the duplicate compile is the cost.
- **CJK.** Liberation Sans has no CJK coverage; a CJK label is tofu in echan's
  reference rasters, while Suzuri may find a host CJK face. The SVG geometry is
  unchanged.

## Working copy and dependency

`../suzuri/` is the immutable upstream checkout; never build or edit it. The
integration lives in a duplicate working copy (for example
`/data/05_src/suzuri-work`) whose `main` mirrors `origin/main`; all work happens
on a feature branch so `git rebase main` stays available. The base commit and app
version are recorded in [`upstream.json`](upstream.json) — read them from there,
not from this page.

The working copy builds the adapter from a vendored copy instead of reaching
into this checkout:

```sh
./platforms/suzuri/sync-host.sh ../suzuri-work   # or SUZURI_WORK=...
```

The script copies the files the host compiles (`crates/`, `platforms/suzuri/`,
the deterministic `assets/fonts/`, and the `vendor/xattr` patch target) into
`<working-copy>/vendor/echan/` and repoints the working copy at it:

```toml
# Cargo.toml (working copy)
echan-suzuri = { path = "vendor/echan/platforms/suzuri" }
```

The vendored tree is generated, replaced on every run, and added to the working
copy's `.gitignore`; re-run the script after changing echan. No echan crate is
published for this yet, and no Suzuri code is copied into echan. When the host
pins `gpui` from git, the script also rewrites the vendored echan workspace's
`gpui` dependency to the same git source and revision, so both build one `gpui`
package.

## GPUI unification gate

The final target is the native `EChartsView` (Path B), so both projects must
resolve the same `gpui` types. The rule is one-way: **GPUI is never modified**;
echan adapts to Suzuri's crate.

Suzuri 0.9 pins GPUI as a git dependency:

```toml
# Cargo.toml (working copy and, after sync-host.sh, vendor/echan)
gpui = { git = "https://github.com/zed-industries/gpui", rev = "..." }
```

echan's standalone workspace keeps depending on crates.io `gpui = "=0.2.2"`,
so it remains standalone. The vendoring script redirects only the generated
copy. With the redirect, verify the intersection:

```sh
cd /data/05_src/suzuri-work
cargo check -p echarts_gpui_probe
cargo run -p echarts_gpui_probe          # paints a P0 chart on DISPLAY
```

`crates/echarts_gpui_probe` is a working-copy member that depends on `echan-gpu`
by path. Every API difference is absorbed inside `echan-gpu` behind the
`suzuri-gpui` feature (`crates/echan-gpu/src/compat.rs`), never by editing GPUI.
`echan-gpu`'s default build and tests stay on crates.io `gpui`.

On hosts without the unversioned X11 development link names
(`libxkbcommon-x11.so`, `libX11-xcb.so`), link the built binary with
`LIBRARY_PATH` pointing at a directory of symlinks to the `.so.0`/`.so.1` files.
This is host tooling; do not add a build script for it.

## Reviewing without Suzuri

```sh
cargo run -p echan-suzuri --example render_block -- fixtures/p0/line-category.json /tmp/line.png
cargo run -p echan-suzuri --example render_block -- fixtures/p0/line-category.json /tmp/line.svg
```

The example exercises the same `render_block` call the editor makes and then
rasterizes the SVG with echan's backend. It prints diagnostics to stderr.

## Tests

```sh
cargo test -p echan-suzuri
```

Covers both block forms (fence info and div attributes), nested chart divs,
inline/external equivalence (byte-identical SVG), a missing external source
diagnostic, deterministic double render, the transparent dark background,
invalid JSON as a fatal error, a rejected JavaScript formatter that still
renders, cancellation, and the interactive series cap.
