//! Keeps an open notebook in step with its file.
//!
//! A notebook's cells are parsed out of a text buffer and edited on their own, so
//! the project reloading that buffer after an agent rewrote the file reaches none
//! of them, and the next save wrote the stale cells over the agent's work. Here
//! the notebook watches the buffer: a notebook without edits follows the file, and
//! one with edits reports a conflict, which stops autosave and makes a save ask.

use super::autosave::NotebookEditorEvent;
use super::*;
use collections::HashSet;
use gpui::Window;
use language::{Buffer, BufferEvent};

/// The contents of the notebook's buffer that the cells were last loaded from or
/// written to.
pub(super) struct SyncedContents {
    version: clock::Global,
    cells: Vec<SyncedCell>,
    kernel_name: Option<String>,
    /// Whether cells were run or cleared since.
    pub(super) outputs_changed: bool,
    /// Whether the last save did not reach the disk.
    pub(super) save_failed: bool,
}

struct SyncedCell {
    id: CellId,
    /// The cell as it is in the file, without its id.
    contents: serde_json::Value,
}

impl SyncedContents {
    pub(super) fn new(item: &NotebookItem) -> Self {
        Self {
            version: item.synced_version.clone(),
            kernel_name: kernel_name(&item.notebook),
            outputs_changed: false,
            save_failed: false,
            cells: item
                .notebook
                .cells
                .iter()
                .map(|cell| SyncedCell {
                    id: cell.id().clone(),
                    contents: contents_without_id(cell),
                })
                .collect(),
        }
    }
}

fn kernel_name(notebook: &nbformat::v4::Notebook) -> Option<String> {
    let kernelspec = notebook.metadata.kernelspec.as_ref()?;
    Some(kernelspec.name.clone())
}

fn contents_without_id(cell: &nbformat::v4::Cell) -> serde_json::Value {
    let mut contents = serde_json::to_value(cell).log_err().unwrap_or_default();
    if let Some(contents) = contents.as_object_mut() {
        contents.remove("id");
    }
    contents
}

fn parse_notebook(text: &str) -> Result<nbformat::v4::Notebook> {
    if text.trim().is_empty() {
        return Ok(nbformat::v4::Notebook {
            nbformat: 4,
            nbformat_minor: 5,
            cells: Vec::new(),
            metadata: serde_json::from_str("{}")?,
        });
    }
    let mut json: serde_json::Value = serde_json::from_str(text)?;
    if let Some(cells) = json.get_mut("cells").and_then(|cells| cells.as_array_mut()) {
        for cell in cells {
            if cell.get("id").is_none() {
                cell["id"] = serde_json::Value::String(Uuid::new_v4().to_string());
            }
        }
    }
    nbformat::parse_notebook(&serde_json::to_string(&json)?)
        .context("Failed to parse notebook")
        .and_then(upgrade_notebook)
}

impl NotebookEditor {
    pub(super) fn watch_buffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.notebook_item.read(cx).buffer.clone();
        cx.subscribe_in(&buffer, window, Self::handle_buffer_event)
            .detach();
    }

    fn handle_buffer_event(
        &mut self,
        _: &Entity<Buffer>,
        event: &BufferEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            BufferEvent::Reloaded | BufferEvent::Saved => {
                // Unsaved outputs are no reason to ask: they survive the reload.
                let has_edits = self.has_structural_changes()
                    || self.has_content_changes(cx)
                    || self.synced_contents.save_failed;
                if self.is_out_of_sync(cx) && !has_edits {
                    // A file caught halfway through being written does not parse.
                    // The notebook stays in conflict until a later write does.
                    self.load_buffer_contents(window, cx).log_err();
                }
            }
            BufferEvent::FileHandleChanged => {}
            _ => return,
        }
        cx.emit(NotebookEditorEvent::Updated);
        cx.notify();
    }

    /// Whether the file holds something other than what these cells came from.
    pub(super) fn is_out_of_sync(&self, cx: &App) -> bool {
        let buffer = self.notebook_item.read(cx).buffer.read(cx);
        buffer.has_conflict() || buffer.has_edits_since(&self.synced_contents.version)
    }

    pub(super) fn outputs_changed(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.synced_contents.outputs_changed, true) {
            cx.emit(NotebookEditorEvent::Edited);
        }
    }

    /// Whether running the notebook produced something the file lacks: outputs, or
    /// the choice of kernel.
    pub(super) fn has_unsaved_run(&self, cx: &App) -> bool {
        self.synced_contents.outputs_changed
            || self.synced_contents.save_failed
            || kernel_name(&self.notebook_item.read(cx).notebook)
                != self.synced_contents.kernel_name
    }

    /// Records that the buffer now holds what the cells hold.
    pub(super) fn did_write_buffer(&mut self, cx: &mut Context<Self>) {
        let buffer = self.notebook_item.read(cx).buffer.read(cx);
        let version = buffer.version();
        // Parsed back rather than kept from the save, so that it compares equal to
        // the same cell read from the file later.
        let written = parse_notebook(&buffer.text()).log_err();
        let outputs_changed = self.synced_contents.outputs_changed;
        self.notebook_item.update(cx, |item, _| {
            item.synced_version = version;
            if let Some(written) = written {
                item.notebook.cells = written.cells;
            }
        });
        self.synced_contents = SyncedContents {
            outputs_changed,
            ..SyncedContents::new(self.notebook_item.read(cx))
        };
    }

    pub(super) fn reload_from_disk(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let buffer = self.notebook_item.read(cx).buffer.clone();
        let reload = project.update(cx, |project, cx| {
            project.reload_buffers([buffer].into_iter().collect(), true, cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            reload.await.log_err();
            this.update_in(cx, |this, window, cx| {
                // Failing here would leave a notebook whose file is broken with no
                // way to close it except overwriting the file.
                this.load_buffer_contents(window, cx).log_err();
                cx.emit(NotebookEditorEvent::Updated);
            })
        })
    }

    /// Replaces the cells with the buffer's, discarding edits. A cell that neither
    /// the user nor the file changed is kept as it is, with its cursor and with
    /// outputs that were never saved.
    fn load_buffer_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let buffer = self.notebook_item.read(cx).buffer.read(cx);
        let version = buffer.version();
        let notebook = parse_notebook(&buffer.text())?;
        let has_unsaved_kernel =
            kernel_name(&self.notebook_item.read(cx).notebook) != self.synced_contents.kernel_name;

        let focused_cell = self.cell_map.iter().find_map(|(id, cell)| {
            cell.editor(cx)?
                .focus_handle(cx)
                .is_focused(window)
                .then(|| id.clone())
        });
        let selected_cell = self.cell_order.get(self.selected_cell_index).cloned();
        let mut scroll_top = self.cell_list.logical_scroll_top();
        let topmost_cell = self.cell_order.get(scroll_top.item_ix).cloned();

        let ids_on_disk: HashSet<CellId> = notebook
            .cells
            .iter()
            .map(|cell| cell.id().clone())
            .collect();
        let mut unchanged_cells = std::mem::take(&mut self.synced_contents.cells);
        unchanged_cells.retain(|synced| {
            self.cell_map
                .get(&synced.id)
                .is_some_and(|cell| !cell.is_dirty(cx))
        });

        let mut cell_order = Vec::new();
        let mut cell_map = HashMap::default();
        let mut synced_cells = Vec::new();
        let mut replaced_focused_cell = focused_cell.is_some();
        for cell in &notebook.cells {
            let contents = contents_without_id(cell);
            // Notebooks older than format 4.5 have no cell ids and get new ones
            // each time they are read, so those cells match by contents alone.
            let unchanged = unchanged_cells
                .iter()
                .position(|synced| &synced.id == cell.id() && synced.contents == contents)
                .or_else(|| {
                    unchanged_cells.iter().position(|synced| {
                        !ids_on_disk.contains(&synced.id) && synced.contents == contents
                    })
                })
                .map(|index| unchanged_cells.remove(index).id)
                .and_then(|id| Some((id.clone(), self.cell_map.get(&id)?.clone())));
            let (id, cell) = match unchanged {
                Some((id, cell)) => {
                    if focused_cell.as_ref() == Some(&id) {
                        replaced_focused_cell = false;
                    }
                    (id, cell)
                }
                None => (cell.id().clone(), self.load_cell(cell, window, cx)),
            };
            cell_order.push(id.clone());
            cell_map.insert(id.clone(), cell);
            synced_cells.push(SyncedCell { id, contents });
        }

        self.cell_order = cell_order.clone();
        self.original_cell_order = cell_order;
        self.cell_map = cell_map;
        self.synced_contents = SyncedContents {
            version: version.clone(),
            cells: synced_cells,
            kernel_name: kernel_name(&notebook),
            outputs_changed: self.synced_contents.outputs_changed,
            save_failed: false,
        };

        let index_of = |id: Option<CellId>| {
            let id = id?;
            self.cell_order.iter().position(|other| *other == id)
        };
        let selected_cell_index = index_of(selected_cell).unwrap_or(self.selected_cell_index);
        if let Some(index) = index_of(topmost_cell) {
            scroll_top.item_ix = index;
        }
        self.selected_cell_index = selected_cell_index.min(self.cell_order.len().saturating_sub(1));
        self.cell_list.reset(self.cell_order.len());
        self.cell_list.scroll_to(scroll_top);
        self.clear_cell_history();
        if replaced_focused_cell {
            self.notebook_mode = NotebookMode::Command;
            window.focus(&self.focus_handle, cx);
        }

        self.notebook_item.update(cx, |item, cx| {
            let previous = std::mem::replace(&mut item.notebook, notebook);
            let metadata = &mut item.notebook.metadata;
            if has_unsaved_kernel {
                metadata.kernelspec = previous.metadata.kernelspec;
            }
            if metadata.language_info.is_none() {
                metadata.language_info = previous.metadata.language_info;
            }
            item.synced_version = version;
            cx.emit(());
        });
        cx.notify();
        Ok(())
    }

    /// Loads a cell with the subscriptions `NotebookEditor::new` gives the cells it
    /// creates, without which a reloaded cell's run button does nothing.
    fn load_cell(
        &mut self,
        cell: &nbformat::v4::Cell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Cell {
        let id = cell.id().clone();
        let cell = Cell::load(
            cell,
            &self.languages,
            self.notebook_language.clone(),
            window,
            cx,
        );
        match &cell {
            Cell::Code(code_cell) => {
                let id = id.clone();
                cx.subscribe_in(
                    code_cell,
                    window,
                    move |this, _, event, window, cx| match event {
                        CellEvent::Run(cell_id) => this.execute_cell(cell_id.clone(), window, cx),
                        CellEvent::FocusedIn(_) => this.select_cell_by_id(&id, cx),
                    },
                )
                .detach();
            }
            Cell::Markdown(markdown_cell) => {
                cx.subscribe(markdown_cell, |_, cell, event, cx| match event {
                    MarkdownCellEvent::FinishedEditing | MarkdownCellEvent::Run(_) => {
                        cell.update(cx, |cell, cx| cell.reparse_markdown(cx));
                    }
                })
                .detach();
            }
            Cell::Raw(_) => {}
        }
        if let Some(editor) = cell.editor(cx).cloned() {
            cx.subscribe(&editor, move |this, _, event, cx| {
                if let editor::EditorEvent::Focused = event {
                    this.select_cell_by_id(&id, cx);
                }
            })
            .detach();
        }
        cell
    }
}

#[cfg(test)]
pub(in crate::notebook::notebook_ui) mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use project::{FakeFs, Fs as _, ProjectItem as _};
    use serde_json::json;
    use settings::SettingsStore;
    use util::{path, rel_path::rel_path};

    const NOTEBOOK_PATH: &str = path!("/notebooks/test.ipynb");

    /// A notebook with one code cell per source, in a format with or without ids.
    pub(in crate::notebook::notebook_ui) fn notebook_json(
        sources: &[&str],
        with_ids: bool,
    ) -> String {
        let cells = sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let mut cell = json!({
                    "cell_type": "code",
                    "execution_count": null,
                    "metadata": {},
                    "outputs": [],
                    "source": [source],
                });
                if with_ids {
                    cell["id"] = json!(format!("cell-{index}"));
                }
                cell
            })
            .collect::<Vec<_>>();
        json!({
            "cells": cells,
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": if with_ids { 5 } else { 4 },
        })
        .to_string()
    }

    pub(in crate::notebook::notebook_ui) async fn open_notebook(
        contents: String,
        cx: &mut TestAppContext,
    ) -> (
        Arc<FakeFs>,
        Entity<Project>,
        Entity<NotebookEditor>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/notebooks"), json!({ "test.ipynb": contents }))
            .await;
        let project = Project::test(fs.clone(), [path!("/notebooks").as_ref()], cx).await;
        cx.update(|cx| ReplStore::init(fs.clone(), cx));
        let project_path = project.read_with(cx, |project, cx| ProjectPath {
            worktree_id: project.worktrees(cx).next().unwrap().read(cx).id(),
            path: rel_path("test.ipynb").into(),
        });
        let item = cx
            .update(|cx| NotebookItem::try_open(&project, &project_path, cx).unwrap())
            .await
            .unwrap();
        // Only the entity is needed: rendering a notebook animates its kernel icon,
        // which keeps `run_until_parked` from ever returning.
        let cx = cx.add_empty_window();
        cx.executor().allow_parking();
        let notebook = cx.update(|window, cx| {
            cx.new(|cx| NotebookEditor::new(project.clone(), item, window, cx))
        });
        cx.run_until_parked();
        (fs, project, notebook, cx)
    }

    async fn write_as_agent(fs: &FakeFs, contents: &str, cx: &mut VisualTestContext) {
        fs.write(Path::new(NOTEBOOK_PATH), contents.as_bytes())
            .await
            .unwrap();
        cx.run_until_parked();
    }

    pub(in crate::notebook::notebook_ui) fn sources(
        notebook: &Entity<NotebookEditor>,
        cx: &VisualTestContext,
    ) -> Vec<String> {
        notebook.read_with(cx, |notebook, cx| {
            notebook
                .cell_order
                .iter()
                .map(|id| notebook.cell_map[id].current_source(cx))
                .collect()
        })
    }

    pub(in crate::notebook::notebook_ui) fn cell_editor(
        notebook: &Entity<NotebookEditor>,
        index: usize,
        cx: &VisualTestContext,
    ) -> Entity<editor::Editor> {
        notebook.read_with(cx, |notebook, cx| {
            notebook.cell_map[&notebook.cell_order[index]]
                .editor(cx)
                .unwrap()
                .clone()
        })
    }

    pub(in crate::notebook::notebook_ui) fn edit_cell(
        notebook: &Entity<NotebookEditor>,
        index: usize,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        cell_editor(notebook, index, cx).update_in(cx, |editor, window, cx| {
            editor.set_text(text, window, cx);
        });
    }

    pub(in crate::notebook::notebook_ui) fn state(
        notebook: &Entity<NotebookEditor>,
        cx: &VisualTestContext,
    ) -> (bool, bool) {
        notebook.read_with(cx, |notebook, cx| {
            (Item::is_dirty(notebook, cx), notebook.has_conflict(cx))
        })
    }

    #[gpui::test]
    async fn test_notebook_without_edits_follows_its_file(cx: &mut TestAppContext) {
        for with_ids in [true, false] {
            let (fs, _, notebook, cx) =
                open_notebook(notebook_json(&["one", "two"], with_ids), cx).await;
            let unchanged_editor = cell_editor(&notebook, 1, cx);

            write_as_agent(
                &fs,
                &notebook_json(&["one from agent", "two", "three"], with_ids),
                cx,
            )
            .await;

            assert_eq!(
                sources(&notebook, cx),
                ["one from agent", "two", "three"],
                "with ids: {with_ids}"
            );
            assert_eq!(state(&notebook, cx), (false, false));
            assert_eq!(
                cell_editor(&notebook, 1, cx),
                unchanged_editor,
                "a cell the agent left alone keeps its cursor and outputs"
            );
        }
    }

    /// Closing a notebook saves it when it is dirty, so one that is dirty from the
    /// start overwrites its file without having been touched.
    #[gpui::test]
    async fn test_opening_a_notebook_does_not_make_it_dirty(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) = open_notebook(notebook_json(&["one"], true), cx).await;
        assert_eq!(state(&notebook, cx), (false, false));
    }

    #[gpui::test]
    async fn test_unsaved_outputs_are_dirty_and_survive_a_reload(cx: &mut TestAppContext) {
        let (fs, _, notebook, cx) = open_notebook(notebook_json(&["one", "two"], true), cx).await;
        let run_cell = cell_editor(&notebook, 0, cx);
        notebook.update(cx, |notebook, cx| notebook.outputs_changed(cx));
        assert_eq!(state(&notebook, cx), (true, false));

        write_as_agent(&fs, &notebook_json(&["one", "agent"], true), cx).await;
        assert_eq!(sources(&notebook, cx), ["one", "agent"]);
        assert_eq!(cell_editor(&notebook, 0, cx), run_cell);
        assert_eq!(state(&notebook, cx), (true, false));
    }

    #[gpui::test]
    async fn test_edited_notebook_conflicts_until_reloaded(cx: &mut TestAppContext) {
        let (fs, project, notebook, cx) = open_notebook(notebook_json(&["one"], true), cx).await;
        edit_cell(&notebook, 0, "mine", cx);
        write_as_agent(&fs, &notebook_json(&["agent"], true), cx).await;
        assert_eq!(sources(&notebook, cx), ["mine"]);
        assert_eq!(state(&notebook, cx), (true, true));

        notebook
            .update_in(cx, |notebook, window, cx| {
                notebook.reload(project, window, cx)
            })
            .await
            .unwrap();
        cx.run_until_parked();
        assert_eq!(sources(&notebook, cx), ["agent"]);
        assert_eq!(state(&notebook, cx), (false, false));
    }

    #[gpui::test]
    async fn test_overwriting_resolves_the_conflict(cx: &mut TestAppContext) {
        let (fs, project, notebook, cx) = open_notebook(notebook_json(&["one"], true), cx).await;
        edit_cell(&notebook, 0, "mine", cx);
        write_as_agent(&fs, &notebook_json(&["agent"], true), cx).await;
        assert_eq!(state(&notebook, cx), (true, true));

        notebook
            .update_in(cx, |notebook, window, cx| {
                notebook.save(SaveOptions::default(), project, window, cx)
            })
            .await
            .unwrap();
        cx.run_until_parked();
        assert_eq!(state(&notebook, cx), (false, false));
        let saved = fs.load(Path::new(NOTEBOOK_PATH)).await.unwrap();
        assert!(
            saved.contains("mine") && !saved.contains("agent"),
            "{saved}"
        );

        write_as_agent(&fs, &notebook_json(&["agent again"], true), cx).await;
        assert_eq!(sources(&notebook, cx), ["agent again"]);
        assert_eq!(state(&notebook, cx), (false, false));
    }

    #[gpui::test]
    async fn test_saving_is_not_a_change_on_disk(cx: &mut TestAppContext) {
        let (fs, project, notebook, cx) =
            open_notebook(notebook_json(&["one", "two"], true), cx).await;
        edit_cell(&notebook, 0, "mine", cx);
        let editors = [cell_editor(&notebook, 0, cx), cell_editor(&notebook, 1, cx)];
        notebook
            .update_in(cx, |notebook, window, cx| {
                notebook.save(SaveOptions::default(), project, window, cx)
            })
            .await
            .unwrap();
        cx.run_until_parked();
        assert_eq!(state(&notebook, cx), (false, false));
        assert_eq!(
            [cell_editor(&notebook, 0, cx), cell_editor(&notebook, 1, cx)],
            editors
        );

        // What was saved is the base the next change is compared with.
        let saved = fs.load(Path::new(NOTEBOOK_PATH)).await.unwrap();
        write_as_agent(&fs, &saved.replace("two", "agent"), cx).await;
        assert_eq!(sources(&notebook, cx), ["mine", "agent"]);
        assert_eq!(cell_editor(&notebook, 0, cx), editors[0]);
    }

    #[gpui::test]
    async fn test_half_written_file_is_not_overwritten(cx: &mut TestAppContext) {
        let (fs, _, notebook, cx) = open_notebook(notebook_json(&["one"], true), cx).await;
        write_as_agent(&fs, "{ \"cells\": [", cx).await;
        assert_eq!(sources(&notebook, cx), ["one"]);
        assert_eq!(state(&notebook, cx), (false, true));

        write_as_agent(&fs, &notebook_json(&["agent"], true), cx).await;
        assert_eq!(sources(&notebook, cx), ["agent"]);
        assert_eq!(state(&notebook, cx), (false, false));
    }
}
