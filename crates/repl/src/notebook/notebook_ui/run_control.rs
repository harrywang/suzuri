//! Running cells that had no kernel when they were run, stopping them when their kernel
//! goes away, and the menu that gathers what can be done to the whole notebook.

use super::*;
use gpui::Action;
use std::{cell::RefCell, rc::Rc};
use ui::{ContextMenu, ContextMenuEntry, PopoverMenu};

/// Cells run while no kernel was chosen, in the order they were run. They run once one
/// is. Shared with the kernel picker, which forgets them each time it opens: a cell from
/// an earlier visit that ended without a choice must not run much later.
#[derive(Clone, Default)]
pub(super) struct CellsAwaitingKernel(Rc<RefCell<Vec<CellId>>>);

impl CellsAwaitingKernel {
    pub(super) fn add(&self, cell_id: CellId) {
        let mut cells = self.0.borrow_mut();
        if !cells.contains(&cell_id) {
            cells.push(cell_id);
        }
    }

    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn take(&self) -> Vec<CellId> {
        std::mem::take(&mut self.0.borrow_mut())
    }
}

impl NotebookEditor {
    pub(super) fn run_cells_awaiting_kernel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for cell_id in self.cells_awaiting_kernel.take() {
            self.execute_cell(cell_id, window, cx);
        }
    }

    /// Shows new data in every output that the kernel gave this name to, in any cell.
    pub(super) fn update_display(
        &mut self,
        update: &jupyter_protocol::UpdateDisplayData,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(display_id) = update.transient.display_id.as_deref() else {
            return;
        };
        let mut updated = false;
        let mut is_running = false;
        for cell in self.cell_map.values() {
            if let Cell::Code(cell) = cell {
                updated |= cell.update(cx, |cell, cx| {
                    cell.update_display(display_id, &update.data, &update.metadata, window, cx)
                });
                is_running |= cell.read(cx).is_executing();
            }
        }
        if updated {
            self.outputs_changed(is_running, cx);
        }
    }

    /// Called as a running kernel is replaced. It will not answer the requests it was
    /// sent, so their cells would otherwise look busy forever. Cells queued behind a
    /// kernel that is still starting are left alone: they run once it is up.
    pub(super) fn stop_running_cells(&mut self, cx: &mut Context<Self>) {
        for (_, cell_id) in self.execution_requests.drain() {
            if let Some(Cell::Code(cell)) = self.cell_map.get(&cell_id) {
                cell.update(cx, |cell, cx| {
                    cell.stop_execution();
                    cx.notify();
                });
            }
        }
    }

    pub(super) fn render_more_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_outputs = self.has_outputs(window, cx);
        let has_kernel = self.kernel_specification.is_some();
        let is_busy = matches!(self.kernel.status(), KernelStatus::Busy);
        let focus_handle = self.focus_handle.clone();
        let notebook = cx.weak_entity();

        PopoverMenu::new("more-menu")
            .trigger_with_tooltip(
                Self::render_notebook_control("more-menu-button", IconName::Ellipsis, window, cx),
                Tooltip::text("More Options"),
            )
            .anchor(gpui::Anchor::BottomRight)
            .attach(gpui::Anchor::BottomLeft)
            .menu(move |window, cx| {
                let focus_handle = focus_handle.clone();
                let notebook = notebook.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    // Handlers rather than plain actions, which would take the focus
                    // away from the cell being edited.
                    let entry = |label: &'static str,
                                 action: Box<dyn Action>,
                                 disabled: bool,
                                 run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                        let notebook = notebook.clone();
                        ContextMenuEntry::new(label)
                            .action(action)
                            .disabled(disabled)
                            .handler(move |window, cx| {
                                notebook
                                    .update(cx, |notebook, cx| run(notebook, window, cx))
                                    .ok();
                            })
                    };
                    menu.context(focus_handle)
                        .item(entry(
                            "Run All Cells",
                            Box::new(RunAll),
                            false,
                            Self::run_cells,
                        ))
                        .item(entry(
                            "Clear All Outputs",
                            Box::new(ClearOutputs),
                            !has_outputs,
                            Self::clear_outputs,
                        ))
                        .separator()
                        .item(entry(
                            "Interrupt Kernel",
                            Box::new(InterruptKernel),
                            !is_busy,
                            |this, window, cx| this.interrupt_kernel(&InterruptKernel, window, cx),
                        ))
                        .item(entry(
                            "Restart Kernel",
                            Box::new(RestartKernel),
                            !has_kernel,
                            |this, window, cx| this.restart_kernel(&RestartKernel, window, cx),
                        ))
                }))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::autosave::tests::open_in_workspace;
    use super::super::disk_sync::tests::notebook_json;
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use jupyter_protocol::JupyterKernelspec;

    /// A kernel that cannot start, which is enough to see that cells are sent to it.
    fn missing_kernel() -> KernelSpecification {
        KernelSpecification::Jupyter(LocalKernelSpecification {
            name: "missing".to_string(),
            path: PathBuf::from("/nonexistent/python3"),
            kernelspec: JupyterKernelspec {
                argv: vec!["/nonexistent/python3".to_string()],
                display_name: "Missing".to_string(),
                language: "python".to_string(),
                interrupt_mode: None,
                metadata: None,
                env: None,
            },
        })
    }

    fn running(notebook: &Entity<NotebookEditor>, cx: &VisualTestContext) -> Vec<bool> {
        notebook.read_with(cx, |notebook, cx| {
            notebook
                .cell_order
                .iter()
                .map(|id| match &notebook.cell_map[id] {
                    Cell::Code(cell) => cell.read(cx).is_executing(),
                    _ => false,
                })
                .collect()
        })
    }

    fn run_cell(notebook: &Entity<NotebookEditor>, index: usize, cx: &mut VisualTestContext) {
        notebook.update_in(cx, |notebook, window, cx| {
            notebook.execute_cell(notebook.cell_order[index].clone(), window, cx);
            assert!(notebook.kernel_picker_handle.is_deployed());
        });
    }

    #[gpui::test]
    async fn test_choosing_a_kernel_runs_the_cells_that_asked_for_it(cx: &mut TestAppContext) {
        let json = notebook_json(&["one", "two", "three"], true);
        let (_, _, notebook, cx) = open_in_workspace(json, cx).await;
        run_cell(&notebook, 2, cx);
        run_cell(&notebook, 0, cx);
        assert_eq!(running(&notebook, cx), [false, false, false]);

        // Not parked after this: a starting kernel's icon is animated.
        notebook.update_in(cx, |notebook, window, cx| {
            notebook.change_kernel(missing_kernel(), window, cx);
        });
        assert_eq!(running(&notebook, cx), [true, false, true]);
    }

    #[gpui::test]
    async fn test_a_cell_updates_what_another_cell_has_shown(cx: &mut TestAppContext) {
        use jupyter_protocol::{DisplayData, MediaType, Transient, UpdateDisplayData};

        let json = notebook_json(&["one", "two"], true);
        let (_, _, notebook, cx) = open_in_workspace(json, cx).await;
        notebook.update_in(cx, |notebook, window, cx| {
            let Some(Cell::Code(shown_in)) = notebook.cell_map.get(&notebook.cell_order[0]) else {
                panic!("expected a code cell");
            };
            let shown_in = shown_in.clone();
            let mut display = DisplayData::new(MediaType::Plain("old".into()).into());
            display.transient = Some(Transient {
                display_id: Some("chart".to_string()),
            });
            let display: JupyterMessage = display.into();
            shown_in.update(cx, |cell, cx| cell.handle_message(&display, window, cx));

            // Sent by the run of a cell that has shown nothing itself.
            let update: JupyterMessage =
                UpdateDisplayData::new(MediaType::Plain("new".into()).into(), "chart").into();
            let update = update.with_parent(&display);
            notebook.execution_requests.insert(
                display.header.msg_id.clone(),
                notebook.cell_order[1].clone(),
            );
            notebook.route(&update, window, cx);

            let saved = shown_in.read(cx).to_nbformat_cell(cx);
            let saved = serde_json::to_value(saved).unwrap();
            assert_eq!(
                saved["outputs"][0]["data"]["text/plain"],
                serde_json::json!(["new"])
            );
        });
    }

    #[gpui::test]
    async fn test_closing_the_kernel_picker_forgets_the_cells_that_opened_it(
        cx: &mut TestAppContext,
    ) {
        let json = notebook_json(&["one", "two"], true);
        let (_, _, notebook, cx) = open_in_workspace(json, cx).await;
        run_cell(&notebook, 0, cx);
        notebook.update_in(cx, |notebook, window, cx| {
            let picker = notebook.kernel_picker_handle.clone();
            picker.hide(cx);
            window.defer(cx, move |window, cx| {
                assert!(!picker.is_deployed());
                picker.show(window, cx);
            });
        });
        cx.run_until_parked();
        notebook.update_in(cx, |notebook, window, cx| {
            assert!(notebook.kernel_picker_handle.is_deployed());
            notebook.change_kernel(missing_kernel(), window, cx);
        });
        assert_eq!(running(&notebook, cx), [false, false]);
    }

    #[gpui::test]
    async fn test_restarting_the_kernel_stops_the_cell_it_was_running(cx: &mut TestAppContext) {
        let json = notebook_json(&["one"], true);
        let (_, _, notebook, cx) = open_in_workspace(json, cx).await;
        notebook.update_in(cx, |notebook, window, cx| {
            let cell_id = notebook.cell_order[0].clone();
            let Cell::Code(cell) = &notebook.cell_map[&cell_id] else {
                panic!("expected a code cell");
            };
            cell.update(cx, |cell, _| cell.start_execution());
            notebook
                .execution_requests
                .insert("request".to_string(), cell_id);
            notebook.kernel_specification = Some(missing_kernel());
            notebook.restart_kernel(&RestartKernel, window, cx);
        });
        assert_eq!(running(&notebook, cx), [false]);
    }
}
