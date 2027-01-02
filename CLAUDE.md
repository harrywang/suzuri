# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

The shared agent rules (Rust conventions, GPUI primer, PR hygiene) live in
`AGENTS.md`, upstream Zed's file (it replaced `.rules` in zed#66716). They apply here too:

@AGENTS.md

Per `AGENTS.md`, do not edit it inline during feature work — propose additions in
the PR description instead. The fork's one delta there is the removal of upstream's
README review-banner rule (`7b71f9e3c5e`); a merge that brings it back resolves by
dropping it again. Upstream deleted its `CLAUDE.md`, so every merge that touches it
is a modify/delete conflict: keep ours. This file (`CLAUDE.md`) is the Suzuri-specific
layer and is safe to edit.

## What this repository is

Suzuri is a **fork of [Zed](https://github.com/zed-industries/zed)** that turns it into
a research writing environment: an Obsidian-style live-preview markdown editor. It tracks
Zed's `main` and merges upstream. Almost everything in `crates/` (243 crates) is upstream
Zed and should be treated as vendor code.

The fork's own changes are small and additive:

| Area | Files |
| --- | --- |
| Live preview (the feature) | `crates/markdown_live_preview/` |
| Mermaid's `layered` layout, the stand-in for ELK, whose EPL-2.0 port a GPL build cannot ship (#227). `test_mermaid_layered_layout_is_available` fails if a merge drops it | `crates/mermaid_render/Cargo.toml` (one feature) |
| Mermaid labels in Chinese on macOS: a font usvg can draw is named ahead of PingFang, whose `hvgl` outlines it cannot (`suzuri_chinese_labels_are_drawn` fails if a merge drops it; delete once GPUI's `fallback_font` skips such fonts for SVG text). Nodes are colored one by one only in mindmap and kanban diagrams, as in Mermaid, where Zed also colors flowchart, state, block and architecture nodes; gray theme accents, such as Suzuri's first cursor color, are never node fills | `crates/mermaid_render/src/mermaid_render.rs`, `crates/mermaid_render/src/render.rs` (two tagged lines), `crates/mermaid_render/tests/check_invalid_attrs.rs` (expected fills) |
| LaTeX math rendering for live preview | `crates/math_render/` |
| PDF viewer (adopted from zed#51040) | `crates/pdf_viewer/` |
| Live Typst/LaTeX preview | `crates/typeset_preview/` |
| Read-only JSON Canvas viewer (`.canvas`; agents write the file, the view follows it) | `crates/json_canvas/`, `crates/zed/src/main.rs` (`init` after `editor::init`, so it wins over the text editor) |
| Local graph: the notes linked to and from the active note, in a split that follows it (Document → Show Local Graph). Links are read from disk and resolved with live preview's `WikilinkTarget`, so a wikilink is drawn to the note that clicking it opens (markdown-link paths are matched as written, without the filesystem's case folding) | `crates/note_graph/`, `crates/markdown_live_preview/src/markdown_live_preview.rs` (`WikilinkTarget`), `crates/zed/src/main.rs` (`init`) |
| Concealment + highlight hooks live preview needs | `crates/editor/src/display_map.rs`, `display_map/fold_map.rs`, `fold.rs`, `crates/editor/src/selections_collection.rs` |
| Native per-line typography and visual row geometry | `crates/editor/src/display_map.rs`, `crates/editor/src/display_map/wrap_map.rs`, `crates/editor/src/editor.rs`, `crates/editor/src/element.rs`, `crates/editor/src/element/header.rs` (sticky scroll keeps base typography), `crates/editor/src/scroll.rs`, `crates/editor/src/scroll/autoscroll.rs`, `crates/terminal_view/src/terminal_element.rs` |
| Inline code in its own font (`markdown_preview.code_font_family`) within a line of prose: the ranges under `HighlightKey::Font(family)` are drawn in that family, and soft wrap measures them in it. It lives in the editor because GPUI's `HighlightStyle` cannot name a font and GPUI is a separate repository (see "GPUI is a git dependency"). `test_inline_code_is_drawn_and_wrapped_in_the_code_font` fails if a merge drops either half | `crates/editor/src/display_map.rs` (`HighlightKey::Font`, `chunk_text_style`, `refresh_wrap_font_highlight`), `display_map/custom_highlights.rs`, `display_map/fold_map.rs` and `display_map/wrap_map.rs`, `crates/editor/src/editor.rs`, `crates/editor/src/element.rs`, `crates/language/src/buffer.rs` (`Chunk::font_family`) |
| Native heading search reveal and Vim integration regressions | `crates/editor/src/editor.rs` (`selection_is_from_search`), `crates/vim/src/test.rs`, `crates/vim/src/test/native_markdown.rs`, `crates/vim/Cargo.toml` (test-only live-preview dependency) |
| Optional plain block quote geometry | `crates/markdown/src/markdown.rs` (style overrides preserve shared renderer defaults) |
| Editable preview navigation, and showing a rendered block's source before an edit lands in it: the editor resolves a selection inside a table or image to the whole block, so one typed letter replaced the table (`test_editing_inside_a_rendered_block_edits_only_there` fails if a merge drops it) | `crates/editor/src/editor.rs` (`RowMotion`, `Addon::blocks_to_reveal_before`; the logic lives in the addon), `crates/editor/src/input.rs` (`handle_input`, one tagged line), `crates/vim/src/motion.rs`, `crates/vim/src/vim.rs`, `crates/vim/src/normal/rendered_blocks.rs` (the Vim commands that show a block's source first, called by one tagged line each in `motion.rs`, `vim.rs`, `normal.rs` and `normal/increment.rs`; a new upstream command that edits characters belongs in its list, or it replaces a whole rendered table) (Vim motions bypass editor actions) |
| Open Thread in Claude Code: hands a Claude Agent thread to `claude --resume <session-id>` in a terminal tab, with install guidance when the CLI is missing | `crates/agent_ui/src/suzuri_open_in_claude_code.rs`, `crates/agent_ui/src/agent_panel.rs` (menu entry), `crates/agent_ui/src/agent_ui.rs` (module) |
| Markdown attachments: drag-and-drop and clipboard paste | `crates/editor/src/items.rs` |
| Project panel header (file/sort/refresh/collapse) and typeset preview menu entry | `crates/project_panel/src/project_panel.rs` |
| Built-in markdown-oxide language server | `crates/languages/src/markdown_oxide.rs`, `crates/languages/src/lib.rs` |
| Preview button for `.typ`/`.tex` | `crates/zed/src/zed/quick_action_bar/preview.rs` |
| Document menu (formatting, citations, export; see "Document menu") and File → Export; new Suzuri items go in the fork-owned file, not `app_menus.rs` | `crates/zed/src/zed/app_menus/document_menu.rs`, `crates/zed/src/zed/app_menus.rs` (three tagged hunks) |
| Jupyter notebooks enabled by default (temporary; see below) | `crates/feature_flags/src/flags.rs`, `crates/repl/src/notebook/notebook_ui.rs`, `crates/repl/src/repl_editor.rs` |
| Notebook undo and redo for moving, inserting and deleting cells (see "Jupyter notebooks") | `crates/repl/src/notebook/notebook_ui/cell_history.rs`, `crates/repl/src/notebook/notebook_ui.rs` (one tagged line in each of the five cell operations, the capture listeners in `render`, the field), `disk_sync.rs` (history cleared on reload), `assets/keymaps/default-*.json` (command-mode bindings) |
| Notebook markdown cells rendered by live preview, so they show math and the rest of what a note shows (see "Jupyter notebooks") | `crates/repl/src/notebook/cell.rs`, `crates/repl/Cargo.toml`, `crates/markdown_live_preview/src/markdown_live_preview.rs` (`reveal_source_only_while_focused`) |
| Notebook cell list scrollbar, following the editor's `scrollbar.show` (see "Jupyter notebooks") | `crates/repl/src/notebook/notebook_ui.rs` (`cell_list`, and `measure_all` in `new`) |
| In-app updates from GitHub releases (see "Cutting a release") | `crates/suzuri_update/`, `crates/auto_update/src/auto_update.rs` (`init`, `get_release_asset`, `release_notes_url`, the macOS and Linux installers), `crates/auto_update_ui/src/auto_update_ui.rs` (app name), `crates/release_channel/src/lib.rs` (`poll_for_updates`) |
| Files changed on disk while open: autosave looks at the file before writing, a notification offers Reload from Disk or Overwrite when there are unsaved edits, and notebooks follow their file (upstream's never noticed a change, and were dirty from the moment they opened, so closing one overwrote it) | `crates/suzuri_disk_changes/`, `crates/editor/src/items.rs` (`save`), `crates/repl/src/notebook/notebook_ui/disk_sync.rs`, `crates/repl/src/notebook/notebook_ui.rs` (tagged hunks), `crates/repl/src/notebook/cell.rs` (`CodeCell::new`), `crates/repl/Cargo.toml` |
| Open Recent File: the files opened lately in any window, with Clear Recent Files in the palette (#243, adapted from Zeo). Its list is a database domain of its own, since Zed's `recent_navigation_history` is per workspace | `crates/suzuri_recent_files/`, `crates/zed/src/main.rs` (`init`), `crates/zed/src/zed/app_menus.rs` (menu entries) |
| A window holding only files opens at the last used window size, even when the file has a saved size of its own; folders keep theirs (#249). Permanent, unlike the pending [zed#68585](https://github.com/zed-industries/zed/pull/68585), which it needs. `suzuri_reopened_files_use_the_last_used_window_size` fails if a merge drops it | `crates/workspace/src/workspace.rs` (`new_local`, one tagged block), `crates/workspace/src/persistence.rs` (test) |
| Crash recovery: panic logging and quarantining the file blamed for a launch crash (see "Crash recovery") | `crates/suzuri_recovery/`, `crates/zed/src/main.rs` (panic hook, init), `crates/editor/src/items.rs` (skip on restore), `crates/markdown_live_preview/src/markdown_live_preview.rs` (`register_editor`) |
| Auto sync with a git remote, SoloMD-style: commit, pull (merge) and push a few seconds after changes, pull every 5 minutes; opted into per repository with `suzuri.autosync` in its `.git/config` (Document → Sync). Turn On always targets the opened folder; a plain folder is connected through GitHub's device flow (Suzuri OAuth app owned by the datamonet org, client id in `github.rs`, no secret), which creates the private repository. Timings are the `auto_sync` settings (`sync_delay_seconds`, `pull_interval_minutes`), shown on the settings window's Suzuri page, which is where a fork setting that needs UI goes | `crates/suzuri_sync/` (`suzuri_sync.rs`, `connect.rs`, `github.rs`), `crates/zed/src/main.rs` (`init`), `crates/zed/src/zed/app_menus/document_menu.rs`, `crates/settings_ui/src/suzuri_page.rs`, `crates/settings_ui/src/settings_ui.rs` and `page_data.rs` (one tagged line each) |
| Own config and data folders, separate from Zed's (`APP_NAME = "Suzuri"`, binary still `zed`): one-time copy of an existing user's state, Import from Zed, keychain credentials in shipped builds (see "Own folders") | `crates/suzuri_migration/`, `crates/paths/src/paths.rs` (`APP_NAME`), `crates/zed/src/main.rs` (assert removed, two calls), `crates/onboarding/src/basics_page.rs` and `Cargo.toml` (Zed import button) |
| Remote server provisioning on the dev channel (SSH/Docker/WSL remotes; see "Cutting a release") | `crates/auto_update/src/auto_update.rs` (`get_release_asset`), `crates/remote/src/transport/ssh.rs`, `docker.rs`, `wsl.rs` (`ensure_server_binary`) |
| Issue chooser (Bug, Crash, Feature request; labels, since a user-owned repo has no issue types). Zed's `10_`/`11_` templates are deleted: a merge that brings them back as a modify/delete conflict resolves by keeping them deleted | `.github/ISSUE_TEMPLATE/config.yml`, `.github/ISSUE_TEMPLATE/suzuri_*.yml` |
| Settings plumbing, including Zed's telemetry turned off by default (Suzuri collects none of its own) | `crates/settings_content/`, `assets/settings/default.json` |
| Branding, CLI name, release infrastructure | `crates/zed/Cargo.toml` (bundle metadata), `crates/zed/resources/app-icon-suzuri*`, `crates/zed/resources/windows/app-icon-suzuri.ico`, `assets/images/suzuri_logo.svg`, `crates/install_cli/src/install_cli_binary.rs`, `script/bundle-mac`, `script/bundle-windows.ps1`, `script/bundle-linux`, `.github/workflows/suzuri-release.yml` |

`git log --author="Harry Wang" --name-only` is the authoritative list of touched files.
When editing anything outside that set, assume you are modifying upstream code and keep
the diff minimal — every line added to a shared Zed file is a future merge conflict.

## Commands

```sh
cargo run                                  # debug build (slow; fine for iteration)
cargo run --profile release-fast           # the profile used day to day
cargo run ~/path/to/other/project          # open a different folder (see note below)

./script/clippy                            # NOT cargo clippy; adds --release --all-targets
                                           # --all-features --deny warnings, plus cargo-shear,
                                           # typos, and buf lint when installed locally. The
                                           # chain stops at the first tool missing, so without
                                           # cargo-shear neither typos nor buf runs
./script/clippy -p zed -p typeset_preview  # same flags, only those crates (no --workspace)
cargo fmt --all -- --check

cargo nextest run --workspace --no-fail-fast --no-tests=warn   # what CI runs
cargo nextest run -p markdown_live_preview                     # one crate
cargo nextest run -p markdown_live_preview test_per_token_reveal   # one test (substring filter)
cargo nextest run -E 'test(test_table_structure_extraction)'       # one test (expression filter)
```

`cargo nextest` is strongly preferred over `cargo test` here — `.config/nextest.toml`
sets a 60s slow-timeout that terminates hung tests, serializes `db` tests, and grants
300s to specific known-slow tests. Plain `cargo test --workspace` also tends to fail on
macOS with `Too many open files (os error 24)`.

Other checks CI runs: `./script/prettier`, `./script/check-todos`, `./script/check-keymaps`.
`docs/` is upstream Zed's mdBook (vendor; must pass Prettier at 80 cols:
`cd docs && npx prettier --write src/`). **Suzuri's own user docs are not in this repo.**
They live in the suzuri.ai site repo ([suzuri.ai](https://github.com/harrywang/suzuri.ai),
cloned at `../suzuri.ai`) under `docs/`, MDX pages in `docs/content/docs/` (`writing/`,
`typesetting/`, `reading/`, `reference/keybindings.mdx`, `reference/settings.mdx`). The
separate suzuri-docs repo is archived and read-only. A user-facing fork feature documents
there, with its own PR in that repo.
The same site shows screenshots of the app. Take them from the vaults in
`../suzuri-testbed/screenshots/` with its `open.sh` and `capture.sh`, never from a
personal folder, so a retake after a UI change matches the rest; its README lists the traps.
Visual regression tests: `cargo run -p zed --bin zed-visual-test-runner --features visual-tests`
(prefix with `UPDATE_BASELINE=1` to re-record).

Gotcha: running Zed from `cargo run` and then opening *this* repo inside it leaks Cargo's
env vars into the inner rust-analyzer, causing it to fight the outer build for the target
dir. Open a different folder when dogfooding.

## Live preview architecture

`crates/markdown_live_preview/src/markdown_live_preview.rs` (~3.3k lines) is the whole
feature. There is no rendering pipeline of its own — it is an **`Editor` addon** that
drives existing editor primitives.

**Registration.** `init(cx)` calls `cx.observe_new(register_editor)`, so every `Editor`
gets a `LivePreviewAddon` if its buffer is markdown. Per-editor state (selected image,
active table cell, drag state, explicitly source-revealed block) lives on that addon and
is reached with `editor.addon_mut::<LivePreviewAddon>()`.

**The cycle.** On buffer edit / selection change / theme change:
`extract_markers` walks the tree-sitter tree (`Markdown` + `Markdown-Inline` grammars) into
a `MarkerSet` of `InlineMarker`s and `BlockMarker`s → `recompute` →
`apply_emphasis_highlights` + `apply_heading_line_styles` + `apply_decorations`.
`apply_decorations` writes four kinds of decoration:

1. **Concealments** — `editor.set_concealments(owner, ..)` hides syntax markers (`**`, `` ` ``,
   link targets, list bullets, heading prefixes). This is a *rendering-only* mechanism added
   by this fork in `fold_map.rs`, deliberately separate from real folds: user folds and other
   fold consumers must not see them. `test_concealments_invisible_to_fold_machinery` pins that.
2. **Text highlights** — all under `HighlightKey::MarkdownLivePreview(index)`, where the
   index is one of the module-level constants `STRIKE`/`ITALIC`/`BOLD`/`LINK`/`DEFINITION`/
   `ORDERED_MARKER`. Each index is an independent namespace so one can be cleared without
   disturbing the others; that is a contract, not an implementation detail.
3. **Line styles** — `editor.style_lines` keeps headings in the main editor while refining
   their font scale, wrapping width, and line height. Search, Vim, selections, IME, and
   accessibility therefore remain native editor behavior.
4. **Replace blocks** — `editor.insert_blocks` with `BlockPlacement::Replace` for tables,
   images, rules, frontmatter, mermaid, and other non-text widgets.

**Reveal semantics.** Inline constructs and heading prefixes reveal their source when the
selection *touches* them; search-origin selections keep heading prefixes concealed. Blocks
reveal when the selection reaches their lines. Tables and images are the exception — they
are edited through their widgets and only reveal source via the `</>` button
(`source_revealed`).

**Do not resize your own `BlockStyle::Flex` blocks from a render closure.** The editor
measures and resizes them during prepaint; doing it yourself fights the editor. This
invalidates the obvious-looking fix for image-sizing bugs.

## Tests

`crates/markdown_live_preview/src/tests.rs` uses `EditorTestContext` with `cx.set_state`
markers (`ˇ` for the cursor) and `cx.executor().run_until_parked()`. `markdown_test_context`
registers both the `Markdown` and hidden `Markdown-Inline` languages — live preview needs
both trees, so a test that registers only one silently sees no inline markers.

The `--- Contract tests ---` section at the bottom of that file is load-bearing: those tests
pin behavior this crate *borrows* from `editor` and `gpui`, so an upstream merge that changes
those semantics fails loudly instead of silently degrading live preview. Add to that section
whenever you start depending on a new upstream behavior.

## Upstream merges

Merge weekly. Zed lands roughly 15 commits a day, and conflict pain grows faster than
linearly with drift: reconciling three separate refactors of the same function at once is
far worse than three merges of one refactor each. Treat a month as the hard ceiling.

Merge on a branch (`git checkout -b merge-upstream-YYYY-MM-DD`), never straight onto `main`.
The conflict-free case is the dangerous one — a 41-commit merge landed clean and still failed
to compile because `image_resolver` had gained an `&App` parameter. Dependency *removals*
drift the same way: an upstream dep-cleanup can delete a shared crate's dependency that
only fork code uses — also conflict-free, caught only by `cargo check`. Restore the dep
with a `SUZURI:` tag so the next merge keeps it. Order the checks so drift surfaces early:

1. `cargo check -p markdown_live_preview -p pdf_viewer -p typeset_preview -p languages` first
   — signature drift in `editor`/`markdown`/`gpui`/`workspace` surfaces in the fork's own
   crates and nowhere earlier.
2. `cargo check -p zed -p editor -p project_panel` — the shared files the fork patches.
3. `cargo nextest run -p markdown_live_preview -p pdf_viewer -p typeset_preview` — the
   contract tests catch semantic drift a clean compile hides.
4. `cargo nextest run -p project_panel -p languages`.
5. Bundle and smoke-test the real app: live preview, a PDF, a Typst preview, the panel's
   refresh button. GUI behavior can also be verified without a human at the screen:
   `VisualTestAppContext` (see `crates/zed/src/visual_test_runner.rs`) renders offscreen
   with real Metal and captures screenshots without Screen Recording permission.

### Tests the fork breaks permanently

A full `cargo nextest run --workspace` fails in the same places on every merge. None of
them mean the merge is broken, and all of them are the fork's own doing, so do not spend a
merge chasing them:

| Tests | Why |
| --- | --- |
| 11 save-prompt tests in `workspace` and `zed`, plus `project_panel tests::undo::undo_create_dirty_file` | The fork's `autosave` default in `assets/settings/default.json`. Tests load the shipped defaults, so buffers save themselves and upstream's tests never see the prompt they wait for. Setting `"autosave": "off"` in that file makes all twelve pass. |
| `project_panel project_panel_tests::test_focus_follows_mouse_into_blank_area`, `zed tests::test_open_paths_action` | The fork docks the project panel left (`project_panel.dock` in `assets/settings/default.json`, #146). The first test hovers where the right dock would be, and the second asserts the right dock is open. Setting that default back to `"right"` makes both pass (the second also needs `"autosave": "off"`). |
| `client telemetry::tests::test_telemetry_flush_on_flush_interval`, `test_telemetry_flush_on_max_queue_size`, `test_report_remote_event_tags_origin` | The fork turns Zed's telemetry off (`telemetry.metrics` and `telemetry.diagnostics` in `assets/settings/default.json`), and these tests load the shipped defaults, so no event is ever queued. Setting `"metrics": true` there makes all three pass. |
| `zed tests::test_action_namespaces` | The test pins the exact set of action namespaces, and the fork adds `pdf_viewer`, `typeset_preview`, `json_canvas`, `note_graph`, and `auto_sync`. |
| `language syntax_map::syntax_map_tests::test_markdown_injections_with_same_start_and_different_ends` | The fork drops the `latex` injection from `crates/grammars/src/markdown-inline/injections.scm` (#2), because live preview renders math itself, and the test expects that injection's layer. |
| `collab db_tests::*_postgres` (14) | Need a local Postgres; CI provisions one. |

Anything *else* that fails is worth investigating. Before blaming the merge, check whether
the fork has any delta on the files involved: `git diff $(git merge-base upstream/main main) main -- <path>`.
A failure in a file with no fork delta is upstream's, and `undo_create_dirty_file` is the
cautionary tale — it was recorded here as "fails on clean upstream too", which was wrong
and sent a later session looking in the wrong place.

Conflicts recur in the same handful of registration points (`Cargo.toml` members and paths,
`crates/zed/src/main.rs` init calls, `crates/zed/src/zed.rs` toolbar block,
`quick_action_bar/preview.rs`). `git rerere` is enabled, so a resolution once recorded
replays itself. `README.md` carries `merge=ours` in `.gitattributes` and never conflicts —
that driver needs `git config merge.ours.driver true` once per clone.

### GPUI is a git dependency

Since the 2026-12-19 merge, GPUI and the crates under it (`sum_tree`, `http_client`,
`refineable`, `scheduler` and others) come from
[zed-industries/gpui](https://github.com/zed-industries/gpui) at the revision pinned in
the root `Cargo.toml`; only `gpui_tokio` is still in `crates/`. The fork has no GPUI
delta, and adding one would mean keeping a fork of that repository as well, so put the
change in `editor` or a fork-owned crate instead. GPUI API drift now arrives as a
revision bump, with no file in the merge diff showing it.

## Contributing fixes upstream

Bugs found while working here are usually *upstream Zed* bugs in vendor files, not
Suzuri bugs. Fixing them in the fork converts someone else's bug into a permanent merge
conflict surface; fixing them upstream means the patch returns as ordinary vendor code on
the next weekly merge, at zero fork delta. So fix them upstream — but do the work in this
repo, which already has `upstream` wired, rather than a second clone. Add the PR remote
once:

```sh
git remote add zed-fork https://github.com/harrywang/zed.git
```

Two guardrails matter, and both are easy to get wrong.

**1. Always branch from `upstream/main`, never from Suzuri's `main`.** This is the single
way the workflow goes wrong: branching off `main` drags the fork's entire history into the
pull request.

```sh
git fetch upstream
git worktree add ../suzuri-upstream <branch-name> upstream/main
```

**2. Use a separate worktree; never switch branches in place.** Suzuri's target dir is
~63G and a feature worktree's is ~68G. Checking out an upstream branch in the main
checkout invalidates that incremental build, and checking back invalidates it again — two
near-full rebuilds per fix. A worktree gets its own target dir. Reuse **one** long-lived
upstream worktree across fixes, resetting it to a fresh `upstream/main` each time, rather
than spawning one per bug: the disk cost is per-worktree and it adds up fast.

**Carrying a fix locally.** An upstream PR can sit in review for weeks, so you may also
cherry-pick it onto Suzuri's `main` to get the fix now. That is not free: the local copy
is a delta on a vendor file, and when upstream merges the same patch, the next weekly
merge collides with it. So carry only when waiting actually hurts — data loss, or an
error message so misleading it costs debugging time. Cosmetic fixes should just come back
through the merge.

When carrying one:

- Cherry-pick the upstream commit **unchanged**, so a later merge can recognize it.
- Do **not** tag it `SUZURI:`. That marker means deliberate fork behavior and tells a
  future merge to *preserve* the hunk — the opposite of what you want. A carried fix is
  meant to be deleted the moment upstream's version lands.
- Add a row to the "Pending upstream" table below, with the PR link, so a later merge
  knows to drop the local copy instead of keeping it.
- If review reshapes the patch, the merge conflicts against your local copy — resolve by
  taking upstream's.

## Keeping the vendor surface small

When live preview needs the editor to behave differently, reach for these in order, and
stop at the first that works:

1. **Intercept from the addon.** `Editor::register_action` is upstream's own public API, and
   a listener registered through it runs *before* the editor's built-in handler; calling
   `cx.propagate()` passes the action on. Live preview already does this for `Paste`,
   `Backspace`, `Delete`, `Newline`, and the vertical motions (`MoveUp`, `MoveDown`,
   `SelectUp`, `SelectDown`). Zero vendor lines. `test_quote_arrow_navigation_uses_source_rows`
   fails if that ordering ever changes upstream.
2. **A hook, not the logic.** If no action exists to intercept (Vim's motions bypass editor
   actions entirely), add the smallest generic hook to the vendor file, a trait method with a
   default body plus a thin dispatcher, and keep the reasoning in the fork-owned crate.
   `RowMotion` / `Addon::blocks_to_reveal_before` in `editor.rs` is the model: the addon
   decides which blocks to reveal, the editor only removes them.
3. **Logic in a vendor file** only when neither works, in one contiguous block.

Prefer one contiguous `SUZURI: begin` ... `SUZURI: end` block over call sites sprinkled
through a function Zed edits often: every separate hunk is a separate conflict.

## `SUZURI:` markers

A `SUZURI:` comment marks a deliberate fork change in one of Zed's files and says why, so
that whoever resolves an upstream merge conflict there (Claude does these merges) knows the
lines are intentional and what they are for.

- A marker on its own covers **the next line or the next whole item** (a function, a struct,
  a match arm in braces). That is unambiguous and needs no end marker.
- When the change is **a run of lines inside a larger list that Zed owns** (dependencies in a
  `Cargo.toml`, the settings sections list, struct fields, struct-literal fields), bracket it:
  `// SUZURI: begin. <why>` ... `// SUZURI: end`. Without the end, nothing says where the
  fork's part stops and Zed's resumes.
- Do not tag a fix carried from an upstream PR; see "Carrying a fix locally" above.
- Markers are an aid, not the record. Many older hunks carry none, and adding one to every
  hunk would itself be conflict surface. The exact fork delta for any file is always
  `git diff $(git merge-base upstream/main main) main -- <path>`; use it whenever a conflict
  region has no marker to explain it.

## External contributions

The vendor-hygiene rule applies to incoming PRs too: functional changes belong in
fork-owned crates. Ask contributors to drop commits that touch vendor files or offer
them upstream instead, recording anything worth keeping in the PR description.

### Pending upstream

Fixes carried locally while their pull request is in review, per the rule above. Drop
the local copy once a merge brings the patch back as vendor code, and clear the row.

| Fix | Files | PR |
| --- | --- | --- |
| Notebook save destroyed rich outputs (`display_data` images, HTML tables, JSON) and rewrote `execute_result` as `display_data`; cell source also gained a trailing newline, churning every cell. The outputs half now lives in the fork's own `cell/outputs.rs`, which stays when upstream lands this: only the source half is a carried copy to drop | `crates/repl/src/notebook/cell.rs`, `crates/repl/src/outputs.rs` | [zed#63064](https://github.com/zed-industries/zed/pull/63064) |
| Kernel picker offered an `ipykernel` install for externally managed interpreters, where no installer can succeed, and the failure toast showed uv's trailing `hint:` instead of the reason | `crates/repl/src/kernels/mod.rs`, `crates/repl/src/repl_editor.rs`, `crates/repl/src/components/kernel_options.rs` | [zed#63086](https://github.com/zed-industries/zed/pull/63086) (closed by us to fit the three-PR cap; to resubmit) |
| Kernel picker showed a stale Python environment list: it was scanned once when the notebook opened, so a `.venv` created afterwards never appeared until the tab was reopened. The picker now rescans on open and updates in place. Since the 2026-12-08 merge the store observer lives inside upstream's lazily built picker ([zed#67825](https://github.com/zed-industries/zed/pull/67825)), so the local copy is no longer the PR's diff: rebuild a resubmission on #67825 | `crates/repl/src/components/kernel_options.rs`, `crates/repl/src/notebook/notebook_ui.rs`, `crates/zed/src/zed/quick_action_bar/repl_menu.rs` | [zed#64170](https://github.com/zed-industries/zed/pull/64170) (closed by us to fit the three-PR cap; to resubmit) |
| Kernel picker buried the project's own `.venv` among global interpreters (sorted by ipykernel presence, then name). Environments inside the worktree now sort first. The cherry-pick's test fixture gained `can_install_ipykernel` to compile against the #63086 carry; take upstream's version when either lands | `crates/repl/src/kernels/mod.rs`, `crates/repl/src/components/kernel_options.rs` | [zed#64187](https://github.com/zed-industries/zed/pull/64187) (closed by us to fit the three-PR cap; to resubmit) |
| Running a notebook cell while its kernel was still starting failed with "the kernel is still starting" and the request was dropped, so the cell never ran even once the kernel came up. The notebook now queues the request behind the launch task, a second copy of what `Session::execute` already does. **The PR was closed** (per-contributor PR limit), and the copy is exactly the duplication the redesign below removes, so it stays fork-local until then | `crates/repl/src/notebook/notebook_ui.rs` | [zed#64274](https://github.com/zed-industries/zed/pull/64274) (closed) |
| Notebook kernels outlived their notebook: `start_kernel_tasks` held the session strongly from a detached task, so closing the tab could not drop the editor and the kernel's `Drop` never killed the process, and nothing killed it on quit either. **The PR was closed**: upstream wants kernel lifetime handled in one place rather than a second quit path bolted onto the notebook. The intended redesign moves the kernel lifecycle out of both `Session` and `NotebookEditor` into one UI-free entity that `ReplStore` tracks, to be proposed as a Zed Discussion before any code. When it lands, drop this row and #64274's and take upstream's files wholesale. The weak-handle half (`kernels/*.rs`) is design-neutral and can go upstream on its own | `crates/repl/src/kernels/mod.rs`, `native_kernel.rs`, `remote_kernels.rs`, `ssh_kernel.rs`, `wsl_kernel.rs`, `crates/repl/src/notebook/notebook_ui.rs` | [zed#64275](https://github.com/zed-industries/zed/pull/64275) (closed) |
| A file or project opened for the first time ignored the last used window size, because the default bounds were only saved from windows with nothing open ([#249](https://github.com/harrywang/suzuri/issues/249)). Follow-up to [zed#45204](https://github.com/zed-industries/zed/pull/45204) | `crates/workspace/src/workspace.rs` (`save_window_bounds`), `crates/workspace/src/persistence.rs` (test) | [zed#68585](https://github.com/zed-industries/zed/pull/68585) |

## Jupyter notebooks (temporary fork delta)

Upstream builds the `.ipynb` notebook editor but gates it behind the unreleased
`notebooks` feature flag. That flag cannot be turned on in a shipped build — staff rules
do not apply and `settings.json` overrides are themselves staff-gated
(`FeatureFlagStore::overrides_enabled`) — so `.ipynb` opens as a language-less JSON
buffer. **The whole fork delta exists only to bridge the gap until upstream ships this,
and is designed to be deleted, not maintained.** All three hunks are tagged `SUZURI:`.

1. `crates/feature_flags/src/flags.rs` — `NotebookFeatureFlag::enabled_for_all() -> true`.
   This is deliberately the only lever used to turn the feature on, so registration still
   flows through upstream's own `notebook::init`. Do **not** call
   `register_project_item::<NotebookEditor>` from Suzuri code instead:
   `ProjectItemRegistry::register` *pushes* onto `build_project_item_for_path_fns`, so
   that would leave a duplicate opener the moment upstream flips the flag.
2. `crates/repl/src/repl_editor.rs` — `install_ipykernel_and_assign` split into a
   reusable `install_ipykernel_with(.., on_ready)`. Pure refactor, no behavior change.
3. `crates/repl/src/notebook/notebook_ui.rs` — the notebook's kernel picker now installs
   `ipykernel` when the chosen environment lacks it, matching the toolbar REPL menu.
   Needed because that toolbar menu is hidden for `.ipynb` (no language on the buffer
   means `SessionSupport::Unsupported`), leaving notebooks with no way to recover.

`suzuri_notebooks_are_enabled_without_a_feature_flag` in `notebook_ui.rs` pins item 1, so
a merge that drops the override fails loudly instead of silently reverting to raw JSON.

**When upstream enables notebooks by default**, delete item 1 and its contract test and
take upstream's `flags.rs` wholesale — nothing else is required, because the notebook
editor itself was never forked. Items 2 and 3 are worth upstreaming as a PR; until they
land, they are the only part of this that needs conflict resolution, and
`notebook_ui.rs` is actively developed upstream, so expect to redo hunk 3 occasionally.

**Cell undo and redo (permanent, not part of the bridge above).** Moving, inserting
and deleting cells can be undone (`notebook_ui/cell_history.rs`). Each cell operation
calls `begin_cells_change` on its first line, and the notebook takes undo and redo from
the cell editors with capture-phase listeners in `render`
(`suzuri_capture_listeners_run_before_the_focused_child` pins that ordering). A new
upstream operation that adds, removes or reorders cells needs the same one-line call,
or it cannot be undone.

**Markdown cells render through live preview (permanent, not part of the bridge above).**
Upstream draws a rendered markdown cell with the `markdown` crate, which has no math,
and swaps in the cell's editor only while editing. In Suzuri the cell's editor is both
states: `MarkdownCell::render` in `crates/repl/src/notebook/cell.rs` shows it whenever
live preview is enabled, and `markdown_live_preview::reveal_source_only_while_focused`
keeps all source concealed until the editor has focus. Focusing the editor is what sets
`editing`. With live preview off (the setting, the toggle, or a quarantined file) the
cell falls back to upstream's renderer untouched. The delta is two `SUZURI:` hunks in
`cell.rs` and one dependency in `crates/repl/Cargo.toml`; keep them through a merge, and
`suzuri_markdown_cell_renders_through_live_preview_until_focused` fails if they are lost.
An unfocused cell also joins each paragraph's soft line breaks for display (a
concealment drawn as a space, `MarkerSet::soft_breaks`), so a hard-wrapped notebook
reflows as it does in Jupyter; the source is never rewritten, and the lines return while
the cell is being edited. Notes do not do this.

**Notebooks autosave and are written as Jupyter writes them (permanent).** Upstream's
editor never emits `ItemEvent::Edit`, so autosave never ran for a notebook.
`notebook_ui/autosave.rs` emits it, marks a failed save as unsaved, and serializes with
sorted keys and one-space indentation. Without the fixed key order a chart's formats
come out shuffled at every save, which rewrites the whole file and keeps the old text in
the buffer's history, tens of megabytes per save for a notebook with images. For the
same reason a running cell's outputs are saved every 30 seconds, not at every pause.
[zed#68371](https://github.com/zed-industries/zed/pull/68371) proposes autosave upstream;
if a merge brings it in, keep `to_json`, `replace_contents` and `track_save`.

**Run control (permanent).** `notebook_ui/run_control.rs` runs a cell once the kernel it
asked for is chosen (upstream drops the run), stops cells whose kernel is replaced, and
draws the "…" menu, a dead button upstream. `route` also ignores a kernel's `starting`
status: it is sent once and nothing follows it, so read late it stuck on the status bar.

**Outputs (permanent).** The fork owns how a code cell's outputs change, are drawn and
are saved: `cell/outputs.rs`, `cell/stream_text.rs` (carriage returns, backspaces and
cursor movement, applied to the saved text too) and `cell/text_output.rs` (text in a
read-only editor, boxed above 30 lines or `repl.output_max_height_lines`). Upstream's
`TerminalOutput` keeps 32 lines and lays them all out on every frame, 36 ms at 10,000
lines, so do not go back to it in a merge; it still serves the inline REPL. An output read
from a file is saved as it was until something is printed to it. Tables (data frames) get
the width at which no word is broken and scroll sideways, in `cell/wide_table.rs`: the
`markdown` crate shrinks a table to fit, down to one digit per line.
`suzuri_wide_tables_scroll_instead_of_breaking_words` fails if GPUI or that crate changes
how a table's width is shared among its columns.

**Notebook UX is built in the fork (permanent).** Upstream's notebook editor moves
slowly, so Suzuri fills its gaps itself instead of waiting on Zed (#236): the logic
goes in fork-owned modules beside `notebook_ui.rs` (as `notebook_ui/disk_sync.rs`
does), with thin `SUZURI:` hunks in `notebook_ui.rs`. The cell list's scrollbar is
one such hunk. [zed#65469](https://github.com/zed-industries/zed/pull/65469) proposes
the same scrollbar upstream; if a merge brings it in, take upstream's version and
drop ours.

## Document menu

**Document is the only top-level menu Suzuri adds.** Separate Insert or Format menus,
Obsidian-style, were considered and rejected. A new writing command goes into Document
or its Format submenu.

**Grey out what cannot apply.** macOS enables a menu item when `cx.is_action_available`
finds a listener on the focused dispatch path, so a handler that is always registered
and checks applicability only when it runs leaves the item enabled and answers with a
toast. Register the listener per render, and only while the command can act:
`Editor::register_action_renderer` for editor commands (`markdown_writing::register`),
`Workspace::register_action_renderer` for workspace ones (`markdown_export::init`,
`citations`). Both are upstream APIs, so no vendor lines. The check runs every frame,
so keep it cheap: resolve a path, never copy the buffer's text.

Workspace action listeners are rendered by `MultiWorkspace`, not `Workspace`. A test
that roots its window at `Workspace::test_new` sees every workspace action as
unavailable; root it at `workspace::MultiWorkspace::test_new`, as
`citation_actions_are_available_only_where_they_apply` does. Call
`window.draw(cx).clear(cx)` before asserting on `is_action_available`.

**No `ctrl-alt` shortcuts on Windows.** Windows sends <kbd>AltGr</kbd> as Ctrl+Alt,
and AltGr+0 types `}` on German and similar layouts, so a `ctrl-alt-0` binding would
fire on every brace. The citation and heading shortcuts bind `cmd-alt-*` on macOS and
`ctrl-alt-*` on Linux only. Also taken: `cmd-1`…`cmd-9` (pane switching) and
`ctrl-1`…`ctrl-9` (tab switching), which is why headings use Google Docs'
`cmd-alt` digits rather than Typora's `cmd` digits.

## Adding a setting

The chain is spread across crates and the compiler only catches part of it:

1. `crates/settings_content/src/settings_content.rs` — the `*SettingsContent` struct and its
   field on `SettingsContent`.
2. A `Settings` impl in the consuming crate (e.g. `MarkdownLivePreviewSettings`), reading
   from that content with defaults applied.
3. `crates/settings/src/vscode_import.rs` — constructs the content struct exhaustively, so a
   missing field is a compile error here.
4. `assets/settings/default.json` — the default value plus its user-facing comment.
5. `crates/settings_ui/src/page_data.rs` if it should appear in the settings UI, and
   `docs/content/docs/reference/settings.mdx` in `../suzuri.ai` if it should be documented.

## Cutting a release

Suzuri ships on the **dev** release channel, which is what makes
`[package.metadata.bundle]` — the block carrying Suzuri's branding — the one
`script/bundle-mac` selects, and what tells Zed's updater to update from Suzuri's
GitHub releases (see "In-app updates" below). Do not switch the channel casually:
`bundle-stable` is still Zed's own metadata, so a stable build would install itself
as `Zed.app`, and on any other channel the updater asks Zed's release server.

To release:

1. Bump `SUZURI_VERSION` in `crates/suzuri_update/src/suzuri_update.rs`.
2. Tag `suzuri-v<that same version>` and push the tag.
3. Once the release publishes, run `/update-log` in `../suzuri.ai`, and check that every
   user-facing feature since the previous tag has a page in `../suzuri.ai/docs`.

The two must agree: `SUZURI_VERSION` is what a running build compares against the
newest GitHub release, so a tag ahead of the constant ships a build that never
learns it is out of date. The `check-version` job in
`.github/workflows/suzuri-release.yml` fails the release early rather than letting
that happen.

**Suzuri's version is not the `version` in `crates/zed/Cargo.toml`.** That one is
upstream Zed's own (`Bump Zed to v1.17.0`), which upstream bumps on its own cadence
and every merge brings along — it tracks the Zed base this fork is built on, not
Suzuri's releases, and the two number lines are unrelated. `SUZURI_VERSION` lives in
a fork-owned file precisely so no merge can move it.

**Remote development rides on the release assets.** A shipped build copies
`zed-remote-server-<os>-<arch>` onto an SSH host, and fetches it from the GitHub
release for `SUZURI_VERSION` (`suzuri_update::remote_server_download_url`). Upstream's
`dev` channel refuses to download a server at all and names it `...-dev-build`, so the
fork patches `ensure_server_binary` in the SSH/Docker/WSL transports and
`AutoUpdater::get_release_asset` (all tagged `SUZURI:`) to treat `dev` like a release.
Three consequences: every bundle job must publish its remote server (the workflow's
upload steps do, with `if-no-files-found: error`); client and server must come from the
same commit, so never replace a release's assets by hand; and a locally bundled,
untagged build will look for a release that does not exist — dogfood remoting from a
debug build, which compiles the server from source instead.

**In-app updates.** Zed's own updater (`auto_update`) downloads, installs and
restarts; the fork only points it at Suzuri. On the dev channel it takes its running
version from `SUZURI_VERSION`, resolves the `zed` asset through
`suzuri_update::latest_app_release` (the DMG, installer `.exe` or tarball of the
newest `suzuri-v*` GitHub release), and opens that release's page as the release
notes; Zed's release server is never asked. `ReleaseChannel::poll_for_updates` is
true for a dev build only when `ZED_BUNDLE` was set at compile time, which every
bundle script does, so a `cargo run` build never rsyncs a release over its target
dir. Two installer details are fork-owned: the DMG mounts at an explicit
`-mountpoint` because `bundle-mac` names the volume Suzuri, and the Linux tarball's
folder is `suzuri.app`. All hunks are tagged `SUZURI:`. The macOS install rsyncs
over the running bundle with no rollback, exactly as Zed does; the DMGs are
Developer ID signed and notarized, so the result passes Gatekeeper.

**Single instance.** Upstream skips the single-instance check on the Dev channel, so a
shipped Suzuri on Windows and Linux opened a second process for every file opened from
the desktop (#229). The `SUZURI:` hunk in `crates/zed/src/main.rs` runs it when
`ZED_BUNDLE` is set, except on macOS, where Launch Services already routes opens and a
test bundle must be able to run beside the installed app. The Windows installer's Dev
`$appMutex` in `script/bundle-windows.ps1` is the runtime name,
`Zed-Editor-Dev-Instance-Mutex`. Upstream's names for the other channels do not match
their runtime names, so do not copy theirs back in a merge.

## Crash recovery

The dev channel installs no crash handler (`should_install_crash_handler` is false), so
upstream's fallback prints a panic to stderr and exits. A Dock launch has no stderr, and
session restore then reopens whatever caused the panic, which is how one bad file turned
into an app that quit a fraction of a second after every launch (#56). `suzuri_recovery`
replaces that fallback: the panic and backtrace go into `Suzuri.log` (`~/Library/Logs/Suzuri/` on macOS), and a small
`suzuri-recovery.json` in the data dir records the file most recently activated in any
pane. A panic within 30 seconds of that activation blames the file. On the next launch a
blamed file opens with live preview off (strike one); after two consecutive crashing
launches it is left out of session restore (strike two). A launch that ends without a panic
clears all strikes. The suspect is recorded from a `Pane` observer, which subscribes ahead
of the workspace's own pane handler; that order is load-bearing, because the status bar
reads the newly active editor's display map inside that handler, which is exactly where
a layout panic fires. To reproduce a Dock-style crash and see the log line, run a
source build with `ZED_RELEASE_CHANNEL=nightly` beside the installed app.

## Own folders

Suzuri's `paths::APP_NAME` is "Suzuri", so its settings live in `~/.config/suzuri`,
its data in `~/Library/Application Support/Suzuri` (XDG `suzuri` on Linux,
`%APPDATA%`/`%LOCALAPPDATA%\Suzuri` on Windows), and its log in
`~/Library/Logs/Suzuri/Suzuri.log`. Until 0.5.8 it shared all of Zed's, which is
why upstream's binary-name assert in `main.rs` is gone: the binary stays `zed`.
Project `.zed/` folders and `~/.zed_server` on SSH hosts are deliberately shared.

`suzuri_migration::migrate_from_zed` runs before `init_paths` and copies a Suzuri
user's state (the whole config folder, plus `db/0-dev`, `db/0-global`, `threads`,
`extensions`, `typeset_compilers`, `prompts`, `suzuri-recovery.json`) when Suzuri's
config folder does not exist yet and Zed's data folder shows Suzuri used it
(`db/0-dev` or the recovery file). Zed's folders are never modified. A Zed-only user
gets a clean start and the welcome page's **Zed** import button.

Shipped builds (dev channel with `ZED_BUNDLE`) replace Zed's dev-only
plain-text `development_credentials` provider with the keychain, moving the file's
entries in at startup. Keychain items are named `suzuri:<url>` so they never collide
with Zed's bare-URL items, which also spares macOS permission prompts. A `cargo run`
build keeps the file provider.

Suzuri registers the `suzuri://` URL scheme, not `zed://`, so links on the web keep
opening Zed (`crates/zed/Cargo.toml` bundle metadata, `script/bundle-linux`, `zed.iss`
via `bundle-windows.ps1`, and `cli: register zed scheme`). `OpenListener` rewrites an
incoming `suzuri://` to `zed://`, so every upstream handler applies unchanged. A
`zed://` link clicked in a note stays in Suzuri, but other in-app links that go through
`cx.open_url` (terminal, plain markdown) reach whichever app owns `zed://`.
