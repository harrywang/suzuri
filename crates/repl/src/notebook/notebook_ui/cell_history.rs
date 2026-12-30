//! Undo and redo for changes to a notebook's cells as a whole: moving, inserting and
//! deleting them. A cell's text keeps its own history in its editor.
//!
//! Each change saves the cells as they were before it. Cells are entity handles, so
//! a saved state is a list of ids and handles, and a deleted cell comes back with its
//! text, its outputs and its own undo history.
//!
//! In command mode, undo and redo apply to these changes. In edit mode they do only
//! right after one, before the selected cell's text has changed, so that moving the
//! cell being edited with alt-up can be undone at once. Otherwise the cell's editor
//! undoes its text, as it always has.

use super::*;

/// How many changes can be undone. Saved states keep deleted cells alive.
const MAX_HISTORY: usize = 100;

#[derive(Default)]
pub(super) struct CellHistory {
    undo_stack: Vec<CellsState>,
    redo_stack: Vec<CellsState>,
    /// The state before the change running now. It is saved once the change is
    /// over, and only if the change altered the cells.
    pending: Option<CellsState>,
    /// The cell selected right after the last change, undo or redo, with its text
    /// version then, so that edit mode can tell whether the text changed since.
    last_change: Option<(CellId, clock::Global)>,
}

struct CellsState {
    cell_order: Vec<CellId>,
    cell_map: HashMap<CellId, Cell>,
    selected_cell: Option<CellId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum HistoryDirection {
    Undo,
    Redo,
}

impl NotebookEditor {
    /// Called as a change to the cells starts. The state is saved once the change
    /// is over, which is before any input that follows it.
    pub(super) fn begin_cells_change(&mut self, cx: &mut Context<Self>) {
        self.commit_cells_change(cx);
        self.cell_history.pending = Some(self.cells_state());
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.commit_cells_change(cx))
                .ok();
        });
    }

    fn commit_cells_change(&mut self, cx: &mut Context<Self>) {
        let Some(before) = self.cell_history.pending.take() else {
            return;
        };
        if before.cell_order == self.cell_order {
            return;
        }
        let history = &mut self.cell_history;
        history.undo_stack.push(before);
        if history.undo_stack.len() > MAX_HISTORY {
            history.undo_stack.remove(0);
        }
        history.redo_stack.clear();
        self.cell_history.last_change = self.selected_cell_version(cx);
        cx.emit(autosave::NotebookEditorEvent::Edited);
    }

    /// Forgets every saved state, for when the cells are reloaded from the file.
    pub(super) fn clear_cell_history(&mut self) {
        self.cell_history = CellHistory::default();
    }

    /// Runs as the notebook captures an undo or redo, before the focused cell's
    /// editor sees it, and stops it there when it applies to the cells.
    pub(super) fn capture_history_action(
        &mut self,
        direction: HistoryDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.apply_cell_history(direction, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Undoes or redoes a change to the cells, if one applies now. Returns whether
    /// it did.
    pub(super) fn apply_cell_history(
        &mut self,
        direction: HistoryDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.commit_cells_change(cx);
        let stack = match direction {
            HistoryDirection::Undo => &self.cell_history.undo_stack,
            HistoryDirection::Redo => &self.cell_history.redo_stack,
        };
        if stack.is_empty() {
            return false;
        }
        // The notebook sees undo from every editor inside it, such as the kernel
        // picker's query, and takes only those meant for its cells.
        let applies = match self.notebook_mode {
            NotebookMode::Command => self.focus_handle.is_focused(window),
            NotebookMode::Edit => {
                self.selected_cell_editor(cx)
                    .is_some_and(|editor| editor.focus_handle(cx).is_focused(window))
                    && self.cell_history.last_change.is_some()
                    && self.cell_history.last_change == self.selected_cell_version(cx)
            }
        };
        if !applies {
            return false;
        }

        let current = self.cells_state();
        let history = &mut self.cell_history;
        let (from, to) = match direction {
            HistoryDirection::Undo => (&mut history.undo_stack, &mut history.redo_stack),
            HistoryDirection::Redo => (&mut history.redo_stack, &mut history.undo_stack),
        };
        let Some(state) = from.pop() else {
            return false;
        };
        to.push(current);
        self.restore_cells_state(state, window, cx);
        self.cell_history.last_change = self.selected_cell_version(cx);
        true
    }

    fn cells_state(&self) -> CellsState {
        CellsState {
            cell_order: self.cell_order.clone(),
            cell_map: self.cell_map.clone(),
            selected_cell: self.cell_order.get(self.selected_cell_index).cloned(),
        }
    }

    fn restore_cells_state(
        &mut self,
        state: CellsState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut scroll_top = self.cell_list.logical_scroll_top();
        let topmost_cell = self.cell_order.get(scroll_top.item_ix).cloned();

        self.cell_order = state.cell_order;
        self.cell_map = state.cell_map;
        let index_of = |id: Option<CellId>| {
            let id = id?;
            self.cell_order.iter().position(|other| *other == id)
        };
        let selected_index = index_of(state.selected_cell).unwrap_or(self.selected_cell_index);
        self.selected_cell_index = selected_index.min(self.cell_order.len().saturating_sub(1));
        // A topmost cell that is gone leaves `scroll_top` where it was, clamped.
        scroll_top.item_ix = index_of(topmost_cell)
            .unwrap_or(scroll_top.item_ix)
            .min(self.cell_order.len().saturating_sub(1));
        self.cell_list.reset(self.cell_order.len());
        self.cell_list.scroll_to(scroll_top);
        if !self.cell_order.is_empty() {
            self.cell_list
                .scroll_to_reveal_item(self.selected_cell_index);
        }

        // Selection moves to the cell the change was made on, so the focus follows
        // it: typing must not go on in a cell other than the selected one. The cell
        // being edited may also be gone, taking with it the focus every notebook
        // binding needs.
        if matches!(self.notebook_mode, NotebookMode::Edit) {
            if self.selected_cell_editor(cx).is_some() {
                self.enter_edit_mode(&EnterEditMode, window, cx);
            } else {
                self.notebook_mode = NotebookMode::Command;
                window.focus(&self.focus_handle, cx);
            }
        }
        cx.emit(autosave::NotebookEditorEvent::Edited);
        cx.notify();
    }

    fn selected_cell_editor(&self, cx: &App) -> Option<Entity<editor::Editor>> {
        let id = self.cell_order.get(self.selected_cell_index)?;
        self.cell_map.get(id)?.editor(cx).cloned()
    }

    fn selected_cell_version(&self, cx: &App) -> Option<(CellId, clock::Global)> {
        let id = self.cell_order.get(self.selected_cell_index)?;
        let editor = self.cell_map.get(id)?.editor(cx)?;
        let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
        Some((id.clone(), buffer.read(cx).version()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::disk_sync::tests::{
        cell_editor, edit_cell, notebook_json, open_notebook, sources, state,
    };
    use super::*;
    use gpui::{FocusHandle, TestAppContext, VisualTestContext};

    fn run(
        notebook: &Entity<NotebookEditor>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut NotebookEditor, &mut Window, &mut Context<NotebookEditor>),
    ) {
        notebook.update_in(cx, change);
        cx.run_until_parked();
    }

    fn apply(
        notebook: &Entity<NotebookEditor>,
        direction: HistoryDirection,
        cx: &mut VisualTestContext,
    ) -> bool {
        let applied = notebook.update_in(cx, |notebook, window, cx| {
            notebook.apply_cell_history(direction, window, cx)
        });
        cx.run_until_parked();
        applied
    }

    /// Selects a cell in command mode, with the notebook itself focused.
    fn select(notebook: &Entity<NotebookEditor>, index: usize, cx: &mut VisualTestContext) {
        notebook.update_in(cx, |notebook, window, cx| {
            notebook.selected_cell_index = index;
            notebook.enter_command_mode(window, cx);
        });
    }

    /// Selects a cell and focuses its editor.
    fn edit(notebook: &Entity<NotebookEditor>, index: usize, cx: &mut VisualTestContext) {
        notebook.update_in(cx, |notebook, window, cx| {
            notebook.selected_cell_index = index;
            notebook.enter_edit_mode(&EnterEditMode, window, cx);
        });
    }

    fn command_mode(notebook: &Entity<NotebookEditor>, cx: &mut VisualTestContext) {
        notebook.update_in(cx, |notebook, window, cx| {
            notebook.enter_command_mode(window, cx)
        });
    }

    fn editor_is_focused(editor: &Entity<editor::Editor>, cx: &mut VisualTestContext) -> bool {
        editor.update_in(cx, |editor, window, cx| {
            editor.focus_handle(cx).is_focused(window)
        })
    }

    fn selected_source(notebook: &Entity<NotebookEditor>, cx: &VisualTestContext) -> String {
        notebook.read_with(cx, |notebook, cx| {
            let id = &notebook.cell_order[notebook.selected_cell_index];
            notebook.cell_map[id].current_source(cx)
        })
    }

    #[gpui::test]
    async fn test_moving_a_cell_can_be_undone_and_redone(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) =
            open_notebook(notebook_json(&["one", "two", "three"], true), cx).await;
        select(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        assert_eq!(sources(&notebook, cx), ["two", "three", "one"]);
        assert_eq!(state(&notebook, cx), (true, false));

        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["two", "one", "three"]);
        assert_eq!(selected_source(&notebook, cx), "one");
        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["one", "two", "three"]);
        assert_eq!(
            state(&notebook, cx),
            (false, false),
            "undoing back to the saved order leaves nothing to save"
        );
        assert!(!apply(&notebook, HistoryDirection::Undo, cx));

        assert!(apply(&notebook, HistoryDirection::Redo, cx));
        assert_eq!(sources(&notebook, cx), ["two", "one", "three"]);
        assert!(apply(&notebook, HistoryDirection::Redo, cx));
        assert_eq!(sources(&notebook, cx), ["two", "three", "one"]);
        assert!(!apply(&notebook, HistoryDirection::Redo, cx));
    }

    #[gpui::test]
    async fn test_a_move_that_changes_nothing_is_not_recorded(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) = open_notebook(notebook_json(&["one", "two"], true), cx).await;
        select(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        // The first cell cannot move up, and must not clear the redo it could have.
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_up(window, cx)
        });
        assert!(apply(&notebook, HistoryDirection::Redo, cx));
        assert_eq!(sources(&notebook, cx), ["two", "one"]);
    }

    #[gpui::test]
    async fn test_a_deleted_cell_comes_back_as_it_was(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) =
            open_notebook(notebook_json(&["one", "two", "three"], true), cx).await;
        edit_cell(&notebook, 1, "two, edited", cx);
        let deleted_editor = cell_editor(&notebook, 1, cx);
        select(&notebook, 1, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.delete_cell(window, cx)
        });
        assert_eq!(sources(&notebook, cx), ["one", "three"]);

        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["one", "two, edited", "three"]);
        assert_eq!(
            cell_editor(&notebook, 1, cx),
            deleted_editor,
            "the same cell returns, with its outputs and its own undo history"
        );
        assert_eq!(selected_source(&notebook, cx), "two, edited");

        assert!(apply(&notebook, HistoryDirection::Redo, cx));
        assert_eq!(sources(&notebook, cx), ["one", "three"]);
    }

    #[gpui::test]
    async fn test_undoing_an_insert_while_editing_it_edits_the_cell_before(
        cx: &mut TestAppContext,
    ) {
        let (_, _, notebook, cx) = open_notebook(notebook_json(&["one"], true), cx).await;
        select(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.add_code_block(window, cx)
        });
        assert_eq!(sources(&notebook, cx), ["one", ""]);
        let new_editor = cell_editor(&notebook, 1, cx);
        assert!(
            editor_is_focused(&new_editor, cx),
            "a new cell opens for editing"
        );

        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["one"]);
        let first_editor = cell_editor(&notebook, 0, cx);
        assert!(editor_is_focused(&first_editor, cx));
        notebook.read_with(cx, |notebook, _| {
            assert!(matches!(notebook.notebook_mode, NotebookMode::Edit));
        });
    }

    #[gpui::test]
    async fn test_undo_from_outside_the_cells_is_left_alone(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) = open_notebook(notebook_json(&["one", "two"], true), cx).await;
        select(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        // Focus elsewhere inside the notebook, as in the kernel picker's query.
        let _elsewhere = cx.update(|window, cx| {
            let elsewhere = cx.focus_handle();
            window.focus(&elsewhere, cx);
            elsewhere
        });
        assert!(!apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["two", "one"]);
    }

    #[gpui::test]
    async fn test_undo_while_editing_moves_the_focus_with_the_selection(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) =
            open_notebook(notebook_json(&["one", "two", "three"], true), cx).await;
        select(&notebook, 2, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.delete_cell(window, cx)
        });
        edit(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        assert_eq!(sources(&notebook, cx), ["two", "one"]);

        // Undo the move, then the older delete, without leaving edit mode.
        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["one", "two", "three"]);
        assert_eq!(selected_source(&notebook, cx), "three");
        let restored = cell_editor(&notebook, 2, cx);
        assert!(
            editor_is_focused(&restored, cx),
            "typing goes on in the selected cell"
        );
    }

    #[gpui::test]
    async fn test_edit_mode_undoes_text_once_the_cell_changes(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) = open_notebook(notebook_json(&["one", "two"], true), cx).await;
        edit(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        assert_eq!(sources(&notebook, cx), ["two", "one"]);

        // The moved cell is still selected and its text is unchanged since the move.
        edit_cell(&notebook, 1, "one, edited", cx);
        assert!(
            !apply(&notebook, HistoryDirection::Undo, cx),
            "after typing, undo belongs to the cell's text"
        );

        command_mode(&notebook, cx);
        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["one, edited", "two"]);
    }

    #[gpui::test]
    async fn test_edit_mode_undoes_a_move_right_after_it(cx: &mut TestAppContext) {
        let (_, _, notebook, cx) = open_notebook(notebook_json(&["one", "two"], true), cx).await;
        edit(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        assert!(apply(&notebook, HistoryDirection::Undo, cx));
        assert_eq!(sources(&notebook, cx), ["one", "two"]);
    }

    #[gpui::test]
    async fn test_reloading_from_disk_forgets_the_history(cx: &mut TestAppContext) {
        let (_, project, notebook, cx) =
            open_notebook(notebook_json(&["one", "two"], true), cx).await;
        select(&notebook, 0, cx);
        run(&notebook, cx, |notebook, window, cx| {
            notebook.move_cell_down(window, cx)
        });
        notebook
            .update_in(cx, |notebook, window, cx| {
                notebook.reload(project, window, cx)
            })
            .await
            .unwrap();
        cx.run_until_parked();
        assert_eq!(sources(&notebook, cx), ["one", "two"]);
        assert!(!apply(&notebook, HistoryDirection::Undo, cx));
    }

    // SUZURI: contract test. The notebook takes undo and redo from the focused cell's
    // editor by listening in the capture phase, which GPUI runs from the root down
    // before any bubble listener, and which stops there when told to.
    #[gpui::test]
    fn suzuri_capture_listeners_run_before_the_focused_child(cx: &mut TestAppContext) {
        gpui::actions!(cell_history_contract, [Probe]);

        struct Parent {
            child: FocusHandle,
            stop: bool,
            calls: Vec<&'static str>,
        }

        impl Render for Parent {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .capture_action(cx.listener(|this, _: &Probe, _, cx| {
                        this.calls.push("capture");
                        if this.stop {
                            cx.stop_propagation();
                        }
                    }))
                    .child(div().track_focus(&self.child).on_action(cx.listener(
                        |this, _: &Probe, _, _| {
                            this.calls.push("child");
                        },
                    )))
            }
        }

        let window = cx.add_window(|_, cx| Parent {
            child: cx.focus_handle(),
            stop: false,
            calls: Vec::new(),
        });
        let cx = &mut VisualTestContext::from_window(*window, cx);
        let parent = window.root(cx).unwrap();
        parent.update_in(cx, |parent, window, cx| parent.child.focus(window, cx));
        cx.run_until_parked();

        cx.dispatch_action(Probe);
        parent.update(cx, |parent, _| {
            assert_eq!(parent.calls, ["capture", "child"]);
            parent.calls.clear();
            parent.stop = true;
        });
        cx.dispatch_action(Probe);
        parent.read_with(cx, |parent, _| assert_eq!(parent.calls, ["capture"]));
    }
}
