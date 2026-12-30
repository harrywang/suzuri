//! Tells the workspace when a notebook was edited, which is what autosave waits for,
//! and makes the notebook's save fit to run every time the user pauses.

use super::*;
use gpui::{EntityId, Subscription};
use language::Buffer;
use std::time::Duration;

/// How often a running cell's outputs are saved. The notebook's buffer keeps the text
/// every save replaces, so a chart redrawn many times a second would cost over a
/// hundred megabytes a minute if each pause of a second saved it.
const RUNNING_OUTPUT_SAVE_INTERVAL: Duration = Duration::from_secs(30);

pub enum NotebookEditorEvent {
    /// The notebook's tab may look different.
    Updated,
    /// Something a save would write has changed.
    Edited,
}

/// The cell editors whose edits are reported.
#[derive(Default)]
pub(super) struct WatchedCells(HashMap<EntityId, Subscription>);

impl NotebookEditor {
    pub(super) fn watch_edits(&mut self, cx: &mut Context<Self>) {
        self.watch_cells(cx);
        // Every operation that adds cells also notifies, so none has to remember to
        // watch the cells it creates.
        cx.observe_self(Self::watch_cells).detach();

        // The item emits when a kernel is launched, which counts only if that is not
        // the kernel the file already names.
        let item = self.notebook_item.clone();
        cx.subscribe(&item, |this, _, _, cx| {
            if this.has_unsaved_run(cx) {
                cx.emit(NotebookEditorEvent::Edited);
            }
        })
        .detach();
    }

    fn watch_cells(&mut self, cx: &mut Context<Self>) {
        let mut previous = std::mem::take(&mut self.watched_cells.0);
        self.watched_cells.0 = self
            .cell_map
            .values()
            .filter_map(|cell| cell.editor(cx).cloned())
            .collect::<Vec<_>>()
            .into_iter()
            .map(|editor| {
                let id = editor.entity_id();
                let subscription = previous.remove(&id).unwrap_or_else(|| {
                    cx.subscribe(&editor, |_, _, event, cx| {
                        if let editor::EditorEvent::BufferEdited = event {
                            cx.emit(NotebookEditorEvent::Edited);
                        }
                    })
                });
                (id, subscription)
            })
            .collect();
    }

    /// Reports outputs that the file lacks: at once when their cell is done, and every
    /// `RUNNING_OUTPUT_SAVE_INTERVAL` until then.
    pub(super) fn outputs_changed(&mut self, still_running: bool, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.synced_contents.outputs_changed, true) {
            cx.emit(NotebookEditorEvent::Updated);
        }
        if !still_running {
            self.output_save = None;
            cx.emit(NotebookEditorEvent::Edited);
        } else if self.output_save.is_none() {
            self.output_save = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(RUNNING_OUTPUT_SAVE_INTERVAL)
                    .await;
                this.update(cx, |this, cx| {
                    this.output_save = None;
                    if this.synced_contents.outputs_changed {
                        cx.emit(NotebookEditorEvent::Edited);
                    }
                })
                .ok();
            }));
        }
    }

    /// `save_impl` marks the notebook as saved before it writes, so that edits made
    /// meanwhile count as unsaved. This takes the mark back if the write fails.
    pub(super) fn track_save(
        &mut self,
        save: Task<Result<()>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.synced_contents.save_failed = false;
        cx.spawn(async move |this, cx| {
            let result = save.await;
            this.update(cx, |this, cx| {
                this.synced_contents.save_failed = result.is_err();
                cx.emit(NotebookEditorEvent::Updated);
                cx.notify();
            })
            .ok();
            result
        })
    }
}

/// The notebook as Jupyter writes it: sorted keys, one space of indentation and a final
/// newline. Saving then changes only what the user changed, in the file as well as in
/// its git diff. The order also has to be fixed for `replace_contents` to find little
/// to replace: a chart's formats otherwise come out in a new order at every save.
pub(super) fn to_json(notebook: &impl serde::Serialize) -> Result<String> {
    let mut value = serde_json::to_value(notebook)?;
    value.sort_all_objects();
    let mut json = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut json, formatter);
    serde::Serialize::serialize(&value, &mut serializer)?;
    json.push(b'\n');
    Ok(String::from_utf8(json)?)
}

/// Makes the buffer hold `contents`, editing only the part that differs. The buffer
/// keeps the text each edit replaces, so replacing all of a notebook with images in
/// it would cost megabytes at every save.
pub(super) fn replace_contents(buffer: &mut Buffer, contents: &str, cx: &mut Context<Buffer>) {
    let current = buffer.text();
    let mut start = current
        .bytes()
        .zip(contents.bytes())
        .take_while(|(current, new)| current == new)
        .count();
    while !current.is_char_boundary(start) || !contents.is_char_boundary(start) {
        start -= 1;
    }
    let (current_rest, new_rest) = (&current[start..], &contents[start..]);
    let mut suffix = current_rest
        .bytes()
        .rev()
        .zip(new_rest.bytes().rev())
        .take_while(|(current, new)| current == new)
        .count();
    while !current_rest.is_char_boundary(current_rest.len() - suffix)
        || !new_rest.is_char_boundary(new_rest.len() - suffix)
    {
        suffix -= 1;
    }
    let replaced = start..current.len() - suffix;
    let new_text = &new_rest[..new_rest.len() - suffix];
    if replaced.is_empty() && new_text.is_empty() {
        return;
    }
    buffer.edit([(replaced, new_text)], None, cx);
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::disk_sync::tests::{edit_cell, notebook_json, sources};
    use super::*;
    use crate::notebook::CodeCell;
    use gpui::{TestAppContext, UpdateGlobal as _, VisualTestContext};
    use project::{FakeFs, Fs as _, RemoveOptions};
    use serde_json::json;
    use settings::{AutosaveSetting, SettingsStore};
    use util::{path, rel_path::rel_path};
    use workspace::MultiWorkspace;

    const NOTEBOOK_PATH: &str = path!("/notebooks/test.ipynb");
    const DELAY: Duration = Duration::from_millis(1000);

    /// Opens a notebook in a workspace, which is what autosaves it.
    pub(in crate::notebook::notebook_ui) async fn open_in_workspace(
        contents: String,
        cx: &mut TestAppContext,
    ) -> (
        Arc<FakeFs>,
        Entity<Project>,
        Entity<NotebookEditor>,
        &mut VisualTestContext,
    ) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            super::super::init(cx);
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |settings| {
                    settings.workspace.autosave = Some(AutosaveSetting::AfterDelay {
                        milliseconds: (DELAY.as_millis() as u64).into(),
                    });
                });
            });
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
        let window =
            cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = window
            .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
            .unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        let notebook = workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_path(project_path, None, true, window, cx)
            })
            .await
            .unwrap()
            .downcast::<NotebookEditor>()
            .unwrap();
        cx.run_until_parked();
        (fs, project, notebook, cx)
    }

    fn on_disk(fs: &FakeFs) -> String {
        String::from_utf8(fs.read_file_sync(NOTEBOOK_PATH).unwrap()).unwrap()
    }

    fn wait_for_autosave(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(DELAY);
        cx.run_until_parked();
    }

    fn is_dirty(notebook: &Entity<NotebookEditor>, cx: &VisualTestContext) -> bool {
        notebook.read_with(cx, |notebook, cx| Item::is_dirty(notebook, cx))
    }

    #[gpui::test]
    async fn test_every_kind_of_edit_is_autosaved(cx: &mut TestAppContext) {
        let original = notebook_json(&["one", "two"], true);
        let (fs, _, notebook, cx) = open_in_workspace(original.clone(), cx).await;
        wait_for_autosave(cx);
        assert_eq!(on_disk(&fs), original, "opening should not write the file");

        edit_cell(&notebook, 0, "typed", cx);
        cx.run_until_parked();
        assert_eq!(on_disk(&fs), original, "autosave should wait for a pause");
        wait_for_autosave(cx);
        assert!(on_disk(&fs).contains("typed"));
        assert!(!is_dirty(&notebook, cx));

        // A cell added after opening is watched too.
        notebook.update_in(cx, |notebook, window, cx| {
            notebook.add_code_block(window, cx)
        });
        wait_for_autosave(cx);
        let cell_count = |fs: &FakeFs| on_disk(fs).matches("\"cell_type\"").count();
        assert_eq!(cell_count(&fs), 3);
        edit_cell(&notebook, 1, "in the new cell", cx);
        wait_for_autosave(cx);
        assert!(on_disk(&fs).contains("in the new cell"));

        notebook.update_in(cx, |notebook, window, cx| notebook.delete_cell(window, cx));
        wait_for_autosave(cx);
        assert_eq!(cell_count(&fs), 2);
        notebook.update_in(cx, |notebook, window, cx| {
            assert!(notebook.apply_cell_history(cell_history::HistoryDirection::Undo, window, cx));
        });
        wait_for_autosave(cx);
        assert_eq!(cell_count(&fs), 3);

        notebook.update(cx, |notebook, cx| {
            notebook.notebook_item.update(cx, |item, cx| {
                item.notebook.metadata.kernelspec = serde_json::from_value(json!({
                    "display_name": "Chosen", "name": "chosen", "language": "python",
                }))
                .ok();
                cx.emit(());
            })
        });
        wait_for_autosave(cx);
        assert!(on_disk(&fs).contains("Chosen"));
        assert!(!is_dirty(&notebook, cx));
    }

    #[gpui::test]
    async fn test_outputs_are_autosaved_while_a_cell_runs_and_when_it_ends(
        cx: &mut TestAppContext,
    ) {
        let (fs, _, notebook, cx) = open_in_workspace(notebook_json(&["one"], true), cx).await;
        let with_cell =
            |cx: &mut VisualTestContext,
             change: &dyn Fn(&mut CodeCell, &mut Window, &mut Context<CodeCell>)| {
                notebook.update_in(cx, |notebook, window, cx| {
                    let Some(Cell::Code(cell)) = notebook.cell_map.get(&notebook.cell_order[0])
                    else {
                        panic!("expected a code cell");
                    };
                    let still_running = cell.update(cx, |cell, cx| {
                        change(cell, window, cx);
                        cell.is_executing()
                    });
                    notebook.outputs_changed(still_running, cx);
                });
            };
        let print = |text: &str, cx: &mut VisualTestContext| {
            let message: JupyterMessage = jupyter_protocol::StreamContent::stdout(text).into();
            with_cell(cx, &|cell, window, cx| {
                cell.handle_message(&message, window, cx)
            });
        };
        with_cell(cx, &|cell, _, _| cell.start_execution());
        print("step 1", cx);
        wait_for_autosave(cx);
        assert!(is_dirty(&notebook, cx));
        assert!(!on_disk(&fs).contains("step 1"));
        print("step 2", cx);
        cx.executor().advance_clock(RUNNING_OUTPUT_SAVE_INTERVAL);
        wait_for_autosave(cx);
        assert!(on_disk(&fs).contains("step 2"));

        print("step 3", cx);
        with_cell(cx, &|cell, _, _| cell.finish_execution());
        wait_for_autosave(cx);
        assert!(on_disk(&fs).contains("step 3"));
        assert!(!is_dirty(&notebook, cx));
    }

    #[gpui::test]
    async fn test_autosave_leaves_a_file_changed_elsewhere_alone(cx: &mut TestAppContext) {
        let (fs, _, notebook, cx) = open_in_workspace(notebook_json(&["one"], true), cx).await;
        let theirs = notebook_json(&["theirs"], true);
        edit_cell(&notebook, 0, "mine", cx);
        fs.write(Path::new(NOTEBOOK_PATH), theirs.as_bytes())
            .await
            .unwrap();
        wait_for_autosave(cx);
        assert_eq!(on_disk(&fs), theirs);
        assert_eq!(sources(&notebook, cx), ["mine"]);
        assert!(is_dirty(&notebook, cx));
    }

    #[gpui::test]
    async fn test_autosave_does_not_bring_back_a_deleted_file(cx: &mut TestAppContext) {
        let (fs, _, notebook, cx) = open_in_workspace(notebook_json(&["one"], true), cx).await;
        fs.remove_file(Path::new(NOTEBOOK_PATH), RemoveOptions::default())
            .await
            .unwrap();
        cx.run_until_parked();
        edit_cell(&notebook, 0, "typed", cx);
        wait_for_autosave(cx);
        assert!(!fs.is_file(Path::new(NOTEBOOK_PATH)).await);
        assert!(is_dirty(&notebook, cx));
    }

    #[gpui::test]
    async fn test_a_failed_save_leaves_the_notebook_unsaved(cx: &mut TestAppContext) {
        let (fs, project, notebook, cx) =
            open_in_workspace(notebook_json(&["one"], true), cx).await;
        notebook
            .update(cx, |notebook, cx| {
                notebook.mark_as_saved(cx);
                notebook.track_save(Task::ready(Err(anyhow::anyhow!("disk full"))), cx)
            })
            .await
            .unwrap_err();
        assert!(is_dirty(&notebook, cx));

        // The cells hold what the save lost, so a change on disk must not replace them.
        fs.write(
            Path::new(NOTEBOOK_PATH),
            notebook_json(&["theirs"], true).as_bytes(),
        )
        .await
        .unwrap();
        cx.run_until_parked();
        assert_eq!(sources(&notebook, cx), ["one"]);

        notebook
            .update_in(cx, |notebook, window, cx| {
                notebook.save(SaveOptions::default(), project, window, cx)
            })
            .await
            .unwrap();
        assert!(!is_dirty(&notebook, cx));
        assert!(on_disk(&fs).contains("one"));
    }

    #[gpui::test]
    fn test_replacing_contents_edits_only_what_differs(cx: &mut TestAppContext) {
        let cases = [
            ("", "abc", 3),
            ("abc", "", 0),
            ("same", "same", 0),
            ("aaa", "aa", 0),
            ("aa", "aaa", 1),
            ("x = 1; y = 2", "x = 1; z = 2", 1),
            // These pairs share their first or last byte.
            ("a é b", "a è b", 2),
            ("中文", "丮文", 3),
            ("\u{e9}", "\u{1e9}", 2),
        ];
        for (before, after, inserted) in cases {
            let buffer = cx.new(|cx| Buffer::local(before, cx));
            buffer.update(cx, |buffer, cx| {
                let version = buffer.version();
                replace_contents(buffer, after, cx);
                assert_eq!(buffer.text(), after);
                let edited: usize = buffer
                    .edits_since::<usize>(&version)
                    .map(|edit| edit.new.len())
                    .sum();
                assert_eq!(edited, inserted, "{before:?} to {after:?}");
            });
        }
    }

    #[gpui::test]
    async fn test_saving_keeps_the_file_as_jupyter_wrote_it(cx: &mut TestAppContext) {
        let original = include_str!("jupyter.ipynb");
        let (fs, project, notebook, cx) = open_in_workspace(original.to_string(), cx).await;
        for _ in 0..5 {
            notebook
                .update_in(cx, |notebook, window, cx| {
                    notebook.save(SaveOptions::default(), project.clone(), window, cx)
                })
                .await
                .unwrap();
            assert_eq!(on_disk(&fs), original);
        }
        edit_cell(&notebook, 4, "typed", cx);
        wait_for_autosave(cx);
        assert_eq!(
            on_disk(&fs),
            original.replace("\"source\": []", "\"source\": [\n    \"typed\"\n   ]")
        );
    }
}
