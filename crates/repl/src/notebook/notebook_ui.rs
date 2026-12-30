#![allow(unused, dead_code)]
use std::future::Future;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::{Context as _, Result};
use client::proto::ViewId;
use collections::HashMap;
use editor::DisplayPoint;
use feature_flags::{FeatureFlagAppExt as _, NotebookFeatureFlag};
use futures::FutureExt;
use futures::future::Shared;
use gpui::{
    AnyElement, App, Entity, EventEmitter, FocusHandle, Focusable, KeyContext, ListScrollEvent,
    ListState, Point, Task, TaskExt, actions, list, prelude::*,
};
use jupyter_protocol::JupyterKernelspec;
use language::{Language, LanguageRegistry};
use log;
use project::{Project, ProjectEntryId, ProjectPath, WorktreeId};
use settings::Settings as _;
use ui::{CommonAnimationExt, KeyBinding, Tooltip, prelude::*};
use workspace::item::{ItemEvent, SaveOptions, TabContentParams};
use workspace::searchable::SearchableItemHandle;
use workspace::{Item, ItemHandle, Pane, ProjectItem, ToolbarItemLocation};

use super::{Cell, CellEvent, CellPosition, MarkdownCellEvent, RenderableCell};

// SUZURI: an open notebook follows its file on disk and reports conflicts with it.
mod disk_sync;
// SUZURI: undo and redo for moving, inserting and deleting cells.
mod cell_history;
// SUZURI: reporting edits to autosave, and failed saves.
mod autosave;
// SUZURI: cells waiting for a kernel, and the "…" menu.
mod run_control;
// SUZURI: File → New Notebook.
mod new_notebook;

use nbformat::v4::CellId;
use nbformat::v4::Metadata as NotebookMetadata;
use serde_json;
use util::ResultExt as _;
use uuid::Uuid;

use crate::components::{KernelPickerDelegate, KernelSelector};
use crate::kernels::{
    Kernel, KernelSession, KernelSpecification, KernelStatus, LocalKernelSpecification,
    NativeKernelSpecification, NativeRunningKernel, RemoteRunningKernel, SshRunningKernel,
    WslRunningKernel,
};
use crate::notebook::MovementDirection;
use crate::repl_store::ReplStore;

use jupyter_protocol::{ExecuteRequest, JupyterMessage, JupyterMessageContent};
use picker::Picker;
use ui::PopoverMenuHandle;
use zed_actions::editor::{MoveDown, MoveUp};
use zed_actions::notebook::{
    AddCodeBlock, AddMarkdownBlock, ClearOutputs, DeleteCell, EnterCommandMode, EnterEditMode,
    InterruptKernel, MoveCellDown, MoveCellUp, NotebookMoveDown, NotebookMoveUp, OpenNotebook,
    RestartKernel, Run, RunAll, RunAndAdvance,
};

/// Whether the notebook is in command mode (navigating cells) or edit mode (editing a cell).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotebookMode {
    Command,
    Edit,
}

#[derive(PartialEq, Eq)]
enum SelectionMode {
    SelectOnly,
    SelectAndMove,
}

pub(crate) const MEDIUM_SPACING_SIZE: f32 = 12.0;
pub(crate) const GUTTER_WIDTH: f32 = 19.0;
pub(crate) const CODE_BLOCK_INSET: f32 = MEDIUM_SPACING_SIZE;
pub(crate) const CONTROL_SIZE: f32 = 20.0;

const NOTEBOOK_EXTENSION: &str = "ipynb";

pub fn init(cx: &mut App) {
    // SUZURI: see `new_notebook`.
    new_notebook::init(cx);

    if cx.has_flag::<NotebookFeatureFlag>() || std::env::var("LOCAL_NOTEBOOK_DEV").is_ok() {
        workspace::register_project_item::<NotebookEditor>(cx);
    }

    cx.observe_flag::<NotebookFeatureFlag, _>({
        move |flag, cx| {
            if *flag {
                workspace::register_project_item::<NotebookEditor>(cx);
            } else {
                // todo: there is no way to unregister a project item, so if the feature flag
                // gets turned off they need to restart Zed.
            }
        }
    })
    .detach();
}

pub struct NotebookEditor {
    languages: Arc<LanguageRegistry>,
    project: Entity<Project>,
    worktree_id: project::WorktreeId,
    focus_handle: FocusHandle,
    notebook_item: Entity<NotebookItem>,
    notebook_language: Shared<Task<Option<Arc<Language>>>>,
    remote_id: Option<ViewId>,
    cell_list: ListState,
    notebook_mode: NotebookMode,
    selected_cell_index: usize,
    cell_order: Vec<CellId>,
    original_cell_order: Vec<CellId>,
    cell_map: HashMap<CellId, Cell>,
    kernel: Kernel,
    kernel_specification: Option<KernelSpecification>,
    execution_requests: HashMap<String, CellId>,
    kernel_picker_handle: PopoverMenuHandle<Picker<KernelPickerDelegate>>,
    // SUZURI: begin. See `disk_sync`.
    synced_contents: disk_sync::SyncedContents,
    cell_history: cell_history::CellHistory,
    watched_cells: autosave::WatchedCells,
    output_save: Option<Task<()>>,
    cells_awaiting_kernel: run_control::CellsAwaitingKernel,
    // SUZURI: end
}

enum SaveDestination {
    CurrentPath,
    NewPath(ProjectPath),
}

impl NotebookEditor {
    pub fn new(
        project: Entity<Project>,
        notebook_item: Entity<NotebookItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let languages = project.read(cx).languages().clone();
        let language_name = notebook_item.read(cx).language_name();
        let worktree_id = notebook_item.read(cx).project_path.worktree_id;

        let notebook_language = notebook_item.read(cx).notebook_language();
        let notebook_language = cx
            .spawn_in(window, async move |_, _| notebook_language.await)
            .shared();

        let mut cell_order = vec![]; // Vec<CellId>
        let mut cell_map = HashMap::default(); // HashMap<CellId, Cell>

        let cell_count = notebook_item.read(cx).notebook.cells.len();
        for index in 0..cell_count {
            let cell = notebook_item.read(cx).notebook.cells[index].clone();
            let cell_id = cell.id();
            cell_order.push(cell_id.clone());
            let cell_entity = Cell::load(&cell, &languages, notebook_language.clone(), window, cx);

            match &cell_entity {
                Cell::Code(code_cell) => {
                    let cell_id_for_focus = cell_id.clone();
                    cx.subscribe_in(code_cell, window, move |this, _cell, event, window, cx| {
                        match event {
                            CellEvent::Run(cell_id) => {
                                this.execute_cell(cell_id.clone(), window, cx)
                            }
                            CellEvent::FocusedIn(_) => {
                                this.select_cell_by_id(&cell_id_for_focus, cx)
                            }
                        }
                    })
                    .detach();

                    let cell_id_for_editor = cell_id.clone();
                    let editor = code_cell.read(cx).editor().clone();
                    cx.subscribe(&editor, move |this, _editor, event, cx| {
                        if let editor::EditorEvent::Focused = event {
                            this.select_cell_by_id(&cell_id_for_editor, cx);
                        }
                    })
                    .detach();
                }
                Cell::Markdown(markdown_cell) => {
                    cx.subscribe(
                        markdown_cell,
                        move |_this, cell, event: &MarkdownCellEvent, cx| {
                            match event {
                                MarkdownCellEvent::FinishedEditing => {
                                    cell.update(cx, |cell, cx| {
                                        cell.reparse_markdown(cx);
                                    });
                                }
                                MarkdownCellEvent::Run(_cell_id) => {
                                    // run is handled separately by move_to_next_cell
                                    // Just reparse here
                                    cell.update(cx, |cell, cx| {
                                        cell.reparse_markdown(cx);
                                    });
                                }
                            }
                        },
                    )
                    .detach();

                    let cell_id_for_editor = cell_id.clone();
                    let editor = markdown_cell.read(cx).editor().clone();
                    cx.subscribe(&editor, move |this, _editor, event, cx| {
                        if let editor::EditorEvent::Focused = event {
                            this.select_cell_by_id(&cell_id_for_editor, cx);
                        }
                    })
                    .detach();
                }
                Cell::Raw(_) => {}
            }

            cell_map.insert(cell_id.clone(), cell_entity);
        }

        let notebook_handle = cx.entity().downgrade();
        let cell_count = cell_order.len();

        let this = cx.entity();
        // SUZURI: measure every cell up front so the scrollbar's thumb matches the whole
        // notebook rather than the cells laid out so far.
        let cell_list =
            ListState::new(cell_count, gpui::ListAlignment::Top, px(1000.)).measure_all();

        let mut editor = Self {
            project,
            languages: languages.clone(),
            worktree_id,
            focus_handle,
            notebook_item: notebook_item.clone(),
            notebook_language,
            remote_id: None,
            cell_list,
            notebook_mode: NotebookMode::Command,
            selected_cell_index: 0,
            cell_order: cell_order.clone(),
            original_cell_order: cell_order.clone(),
            cell_map: cell_map.clone(),
            kernel: Kernel::Shutdown,
            kernel_specification: None,
            execution_requests: HashMap::default(),
            kernel_picker_handle: PopoverMenuHandle::default(),
            // SUZURI: begin. See `disk_sync`.
            synced_contents: disk_sync::SyncedContents::new(notebook_item.read(cx)),
            cell_history: Default::default(),
            watched_cells: Default::default(),
            output_save: None,
            cells_awaiting_kernel: Default::default(),
        };
        editor.watch_buffer(window, cx);
        editor.watch_edits(cx);
        // SUZURI: end
        editor.launch_default_kernel(window, cx);
        editor.refresh_language(cx);

        cx.subscribe(&notebook_item, |this, _item, _event, cx| {
            this.refresh_language(cx);
        })
        .detach();

        // A kernel is spawned into its own session, so nothing reaps it when Zed
        // exits, and entities are not dropped on quit either, so the kernel's
        // `Drop` never runs. Without this the kernel process outlives the app.
        // `ReplStore` does the same for REPL sessions, which a notebook is not.
        cx.on_app_quit(|editor, _cx| {
            editor.shutdown_kernel();
            std::future::ready(())
        })
        .detach();

        editor
    }

    fn shutdown_kernel(&mut self) {
        if let Kernel::RunningKernel(mut kernel) =
            std::mem::replace(&mut self.kernel, Kernel::Shutdown)
        {
            kernel.kill();
        }
    }

    fn refresh_kernelspecs(project: &Entity<Project>, worktree_id: WorktreeId, cx: &mut App) {
        ReplStore::global(cx)
            .update(cx, |store, cx| {
                store.refresh_python_kernelspecs(worktree_id, project, cx)
            })
            .detach_and_log_err(cx);
    }

    fn refresh_language(&mut self, cx: &mut Context<Self>) {
        let notebook_language = self.notebook_item.read(cx).notebook_language();
        let task = cx.spawn(async move |this, cx| {
            let language = notebook_language.await;
            if let Some(this) = this.upgrade() {
                this.update(cx, |this, cx| {
                    for cell in this.cell_map.values() {
                        if let Cell::Code(code_cell) = cell {
                            code_cell.update(cx, |cell, cx| {
                                cell.set_language(language.clone(), cx);
                            });
                        }
                    }
                });
            }
            language
        });
        self.notebook_language = task.shared();
    }

    fn has_structural_changes(&self) -> bool {
        self.cell_order != self.original_cell_order
    }

    fn has_content_changes(&self, cx: &App) -> bool {
        self.cell_map.values().any(|cell| cell.is_dirty(cx))
    }

    pub fn to_notebook(&self, cx: &App) -> nbformat::v4::Notebook {
        let cells: Vec<nbformat::v4::Cell> = self
            .cell_order
            .iter()
            .filter_map(|cell_id| {
                self.cell_map
                    .get(cell_id)
                    .map(|cell| cell.to_nbformat_cell(cx))
            })
            .collect();

        let metadata = self.notebook_item.read(cx).notebook.metadata.clone();

        nbformat::v4::Notebook {
            metadata,
            nbformat: 4,
            nbformat_minor: 5,
            cells,
        }
    }

    pub fn mark_as_saved(&mut self, cx: &mut Context<Self>) {
        self.original_cell_order = self.cell_order.clone();
        // SUZURI: see `disk_sync`.
        self.synced_contents.outputs_changed = false;

        for cell in self.cell_map.values() {
            match cell {
                Cell::Code(code_cell) => {
                    code_cell.update(cx, |code_cell, cx| {
                        let editor = code_cell.editor();
                        editor.update(cx, |editor, cx| {
                            editor.buffer().update(cx, |buffer, cx| {
                                if let Some(buf) = buffer.as_singleton() {
                                    buf.update(cx, |b, cx| {
                                        let version = b.version();
                                        b.did_save(version, None, cx);
                                    });
                                }
                            });
                        });
                    });
                }
                Cell::Markdown(markdown_cell) => {
                    markdown_cell.update(cx, |markdown_cell, cx| {
                        let editor = markdown_cell.editor();
                        editor.update(cx, |editor, cx| {
                            editor.buffer().update(cx, |buffer, cx| {
                                if let Some(buf) = buffer.as_singleton() {
                                    buf.update(cx, |b, cx| {
                                        let version = b.version();
                                        b.did_save(version, None, cx);
                                    });
                                }
                            });
                        });
                    });
                }
                Cell::Raw(_) => {}
            }
        }
        cx.notify();
    }

    fn save_impl(
        &mut self,
        destination: SaveDestination,
        project: Entity<Project>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let notebook = self.to_notebook(cx);
        let project_path = self.notebook_item.read(cx).project_path.clone();

        self.mark_as_saved(cx);

        cx.spawn(async move |this, cx| {
            // SUZURI: written as Jupyter writes it; see `autosave`.
            let json = autosave::to_json(&notebook).context("Failed to serialize notebook")?;
            let buffer = project
                .update(cx, |project, cx| project.open_buffer(project_path, cx))
                .await?;
            // SUZURI: begin. Replaces only what changed (see `autosave`), and keeps the
            // notebook's own save from reading as a change on disk. The save goes on if the
            // notebook was closed meanwhile.
            buffer.update(cx, |buffer, cx| {
                autosave::replace_contents(buffer, &json, cx)
            });
            this.update(cx, |this, cx| this.did_write_buffer(cx)).ok();
            // SUZURI: end

            match destination {
                SaveDestination::CurrentPath => {
                    project
                        .update(cx, |project, cx| project.save_buffer(buffer, cx))
                        .await
                }
                SaveDestination::NewPath(new_path) => {
                    project
                        .update(cx, |project, cx| {
                            project.save_buffer_as(buffer, new_path.clone(), cx)
                        })
                        .await?;

                    // The buffer now lives at the new path, so the notebook has
                    // to follow it or the next save writes to the old file.
                    let entry_id = project.read_with(cx, |project, cx| {
                        project.entry_for_path(&new_path, cx).map(|entry| entry.id)
                    });
                    this.update(cx, |this, cx| {
                        this.notebook_item.update(cx, |notebook_item, _| {
                            notebook_item.project_path = new_path;
                            if let Some(entry_id) = entry_id {
                                notebook_item.id = entry_id;
                            }
                        })
                    })
                }
            }
        })
    }

    /// Waits for the worktree's Python environments to be discovered, then starts
    /// the kernel `default_kernel_specification` picks. When it finds none, no
    /// kernel is started and the user is asked to choose one.
    fn launch_default_kernel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (refresh_python, refresh_jupyter) = ReplStore::global(cx).update(cx, |store, cx| {
            (
                store.refresh_python_kernelspecs(self.worktree_id, &self.project, cx),
                store.refresh_kernelspecs(cx),
            )
        });
        let notebook_kernel_name = self
            .notebook_item
            .read(cx)
            .notebook
            .metadata
            .kernelspec
            .as_ref()
            .map(|kernelspec| kernelspec.name.clone());

        // A notebook that names no kernel has nothing to match, so skip waiting
        // on discovery and show "Select Kernel" at once, as Jupyter and VS Code
        // do. The refreshes still run so the picker opens populated.
        if notebook_kernel_name.is_none() {
            refresh_python.detach_and_log_err(cx);
            refresh_jupyter.detach_and_log_err(cx);
            self.kernel = Kernel::Shutdown;
            cx.notify();
            return;
        }

        let pending_kernel = cx
            .spawn_in(window, async move |this, cx| {
                let (python, jupyter) = futures::join!(refresh_python, refresh_jupyter);
                python.log_err();
                jupyter.log_err();

                let launch = this
                    .update_in(cx, |this, window, cx| {
                        // The user picked a kernel while environments were loading.
                        if this.kernel_specification.is_some() {
                            return None;
                        }
                        let spec = default_kernel_specification(
                            ReplStore::global(cx).read(cx),
                            this.worktree_id,
                            notebook_kernel_name.as_deref(),
                        );
                        let Some(spec) = spec else {
                            this.kernel = Kernel::Shutdown;
                            cx.notify();
                            return None;
                        };
                        this.launch_kernel_with_spec(spec, window, cx);
                        match &this.kernel {
                            Kernel::StartingKernel(launch) => Some(launch.clone()),
                            _ => None,
                        }
                    })
                    .ok()
                    .flatten();

                // Cells queued behind this task should run against the launched
                // kernel, not wake up while it is still starting.
                if let Some(launch) = launch {
                    launch.await;
                }
            })
            .shared();

        self.kernel = Kernel::StartingKernel(pending_kernel);
        cx.notify();
    }

    // SUZURI: the notebook's directory. `absolutize` joins with the worktree's own path style,
    // so the result is also valid on the remote side for SSH and WSL kernels. A notebook opened
    // on its own is a single-file worktree whose root is the notebook itself.
    fn kernel_working_directory(&self, cx: &App) -> PathBuf {
        let project_path = &self.notebook_item.read(cx).project_path;
        let Some(worktree) = self
            .project
            .read(cx)
            .worktree_for_id(project_path.worktree_id, cx)
        else {
            return std::env::temp_dir();
        };
        let worktree = worktree.read(cx);
        if worktree.is_single_file() {
            return worktree
                .abs_path()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(std::env::temp_dir);
        }
        match project_path.path.parent() {
            Some(notebook_directory) => worktree.absolutize(notebook_directory),
            None => worktree.abs_path().to_path_buf(),
        }
    }

    fn launch_kernel_with_spec(
        &mut self,
        spec: KernelSpecification,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity_id = cx.entity_id();
        // SUZURI: start the kernel in the notebook's own directory, as Jupyter and VS Code
        // do, so relative paths like `pd.read_csv("train.csv")` resolve next to the notebook
        // rather than at the worktree root.
        let working_directory = self.kernel_working_directory(cx);
        let fs = self.project.read(cx).fs().clone();
        let view = cx.entity();

        self.kernel_specification = Some(spec.clone());

        self.notebook_item.update(cx, |item, cx| {
            let kernel_name = spec.name().to_string();
            let language = spec.language().to_string();

            let display_name = match &spec {
                KernelSpecification::Jupyter(s) => s.kernelspec.display_name.clone(),
                KernelSpecification::PythonEnv(s) => s.kernelspec.display_name.clone(),
                KernelSpecification::JupyterServer(s) => s.kernelspec.display_name.clone(),
                KernelSpecification::SshRemote(s) => s.kernelspec.display_name.clone(),
                KernelSpecification::WslRemote(s) => s.kernelspec.display_name.clone(),
            };

            let kernelspec_json = serde_json::json!({
                "display_name": display_name,
                "name": kernel_name,
                "language": language
            });

            if let Ok(k) = serde_json::from_value(kernelspec_json) {
                item.notebook.metadata.kernelspec = Some(k);
                cx.emit(());
            }
        });

        let kernel_task = match spec {
            KernelSpecification::Jupyter(local_spec) => NativeRunningKernel::new(
                NativeKernelSpecification::Jupyter(local_spec),
                entity_id,
                working_directory,
                fs,
                view,
                window,
                cx,
            ),
            KernelSpecification::PythonEnv(env_spec) => NativeRunningKernel::new(
                NativeKernelSpecification::PythonEnv(env_spec),
                entity_id,
                working_directory,
                fs,
                view,
                window,
                cx,
            ),
            KernelSpecification::JupyterServer(remote_spec) => {
                RemoteRunningKernel::new(remote_spec, working_directory, view, window, cx)
            }

            KernelSpecification::SshRemote(spec) => {
                let project = self.project.clone();
                SshRunningKernel::new(spec, working_directory, project, view, window, cx)
            }
            KernelSpecification::WslRemote(spec) => {
                WslRunningKernel::new(spec, entity_id, working_directory, fs, view, window, cx)
            }
        };

        let pending_kernel = cx
            .spawn(async move |this, cx| {
                let kernel = kernel_task.await;

                match kernel {
                    Ok(kernel) => {
                        this.update(cx, |editor, cx| {
                            editor.kernel = Kernel::RunningKernel(kernel);
                            cx.notify();
                        })
                        .ok();
                    }
                    Err(err) => {
                        log::error!("Kernel failed to start: {:?}", err);
                        this.update(cx, |editor, cx| {
                            editor.kernel = Kernel::ErroredLaunch(err.to_string());
                            cx.notify();
                        })
                        .ok();
                    }
                }
            })
            .shared();

        self.kernel = Kernel::StartingKernel(pending_kernel);
        cx.notify();
    }

    // Note: Python environments are only detected as kernels if ipykernel is installed.
    // Users need to run `pip install ipykernel` (or `uv pip install ipykernel`) in their
    // virtual environment for it to appear in the kernel selector.
    // This happens because we have an ipykernel check inside the function python_env_kernel_specification in mod.rs L:121

    fn change_kernel(
        &mut self,
        spec: KernelSpecification,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Kernel::RunningKernel(kernel) = &mut self.kernel {
            kernel.force_shutdown(window, cx).detach();
        }

        // SUZURI: see `run_control`.
        self.stop_running_cells(cx);

        self.launch_kernel_with_spec(spec, window, cx);
        // SUZURI: see `run_control`.
        self.run_cells_awaiting_kernel(window, cx);
    }

    fn restart_kernel(&mut self, _: &RestartKernel, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(spec) = self.kernel_specification.clone() {
            if let Kernel::RunningKernel(kernel) = &mut self.kernel {
                kernel.force_shutdown(window, cx).detach();
            }

            // SUZURI: see `run_control`.
            self.stop_running_cells(cx);
            self.kernel = Kernel::Restarting;
            cx.notify();

            self.launch_kernel_with_spec(spec, window, cx);
        }
    }

    fn interrupt_kernel(
        &mut self,
        _: &InterruptKernel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Kernel::RunningKernel(kernel) = &self.kernel {
            let interrupt_request = jupyter_protocol::InterruptRequest {};
            let message: JupyterMessage = interrupt_request.into();
            kernel.request_tx().try_send(message).ok();
            cx.notify();
        }
    }

    /// Opens the kernel picker when no kernel is chosen, returning whether it is
    /// open. Until the picker has rendered once its handle cannot open it, and
    /// the cell falls through to report that no kernel is selected.
    fn prompt_for_kernel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.kernel_specification.is_some()
            || !matches!(self.kernel, Kernel::Shutdown | Kernel::ShuttingDown)
        {
            return false;
        }
        // Run All reaches here once per cell; showing again would rebuild the menu.
        if !self.kernel_picker_handle.is_deployed() {
            self.kernel_picker_handle.show(window, cx);
        }
        self.kernel_picker_handle.is_deployed()
    }

    fn execute_cell(&mut self, cell_id: CellId, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt_for_kernel(window, cx) {
            // SUZURI: see `run_control`.
            self.cells_awaiting_kernel.add(cell_id);
            return;
        }

        let code = if let Some(Cell::Code(cell)) = self.cell_map.get(&cell_id) {
            let editor = cell.read(cx).editor().clone();
            let buffer = editor.read(cx).buffer().read(cx);
            buffer
                .as_singleton()
                .map(|b| b.read(cx).text())
                .unwrap_or_default()
        } else {
            return;
        };

        let request = ExecuteRequest {
            code,
            ..Default::default()
        };
        let message: JupyterMessage = request.into();

        if let Some(Cell::Code(cell)) = self.cell_map.get(&cell_id) {
            cell.update(cx, |cell, cx| {
                if cell.has_outputs() {
                    cell.clear_outputs();
                }
                cell.start_execution();
                cx.notify();
            });
        }

        self.send_execute_request(message, cell_id, window, cx);
    }

    /// A kernel takes seconds to come up, and a notebook is usually run the
    /// moment it opens, so a request that arrives while the kernel is still
    /// starting is held until the launch resolves rather than rejected. The
    /// toolbar REPL queues the same way.
    fn send_execute_request(
        &mut self,
        message: JupyterMessage,
        cell_id: CellId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.cell_map.contains_key(&cell_id) {
            return;
        }

        let msg_id = message.header.msg_id.clone();
        let error = match &mut self.kernel {
            Kernel::RunningKernel(kernel) => match kernel.request_tx().try_send(message) {
                Ok(()) => {
                    self.execution_requests.insert(msg_id, cell_id);
                    return;
                }
                Err(err) => format!(
                    "failed to send execute request to kernel (the kernel process may have died): {err}"
                ),
            },
            Kernel::StartingKernel(pending_kernel) => {
                let pending_kernel = pending_kernel.clone();
                cx.spawn_in(window, async move |this, cx| {
                    pending_kernel.await;
                    this.update_in(cx, |editor, window, cx| {
                        editor.send_execute_request(message, cell_id, window, cx);
                    })
                    .ok();
                })
                .detach();
                return;
            }
            Kernel::ErroredLaunch(error) => format!("the kernel failed to launch: {error}"),
            Kernel::ShuttingDown | Kernel::Shutdown if self.kernel_specification.is_none() => {
                // Reached by a cell queued while environments were still being
                // discovered, which has already started executing.
                // SUZURI: see `run_control`.
                if self.prompt_for_kernel(window, cx) {
                    self.cells_awaiting_kernel.add(cell_id.clone());
                }
                "no kernel is selected: choose one from the kernel menu".to_string()
            }
            Kernel::ShuttingDown | Kernel::Shutdown => "the kernel is shut down".to_string(),
            Kernel::Restarting => "the kernel is restarting".to_string(),
        };

        log::error!("notebook: cannot execute cell: {error}");

        if let Some(Cell::Code(cell)) = self.cell_map.get(&cell_id) {
            cell.update(cx, |cell, cx| {
                cell.show_kernel_error(&error, window, cx);
                cx.notify();
            });
        }
    }

    fn get_selected_cell(&self) -> Option<&Cell> {
        self.cell_order
            .get(self.selected_cell_index)
            .and_then(|cell_id| self.cell_map.get(cell_id))
    }

    fn has_outputs(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.cell_map.values().any(|cell| {
            if let Cell::Code(code_cell) = cell {
                code_cell.read(cx).has_outputs()
            } else {
                false
            }
        })
    }

    fn clear_outputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for cell in self.cell_map.values() {
            if let Cell::Code(code_cell) = cell {
                code_cell.update(cx, |cell, cx| {
                    cell.clear_outputs();
                    cx.notify();
                });
            }
        }
        // SUZURI: see `autosave`.
        self.outputs_changed(false, cx);
        cx.notify();
    }

    fn run_cells(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for cell_id in self.cell_order.clone() {
            self.execute_cell(cell_id, window, cx);
        }
    }

    fn run_current_cell(&mut self, _: &Run, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell_id) = self.cell_order.get(self.selected_cell_index).cloned() else {
            return;
        };
        let Some(cell) = self.cell_map.get(&cell_id) else {
            return;
        };
        match cell {
            Cell::Code(_) => {
                self.execute_cell(cell_id, window, cx);
            }
            Cell::Markdown(markdown_cell) => {
                // for markdown, finish editing and move to next cell
                let is_editing = markdown_cell.read(cx).is_editing();
                if is_editing {
                    markdown_cell.update(cx, |cell, cx| {
                        cell.run(cx);
                    });
                    self.enter_command_mode(window, cx);
                }
            }
            Cell::Raw(_) => {}
        }
    }

    fn run_and_advance(&mut self, _: &RunAndAdvance, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cell_id) = self.cell_order.get(self.selected_cell_index).cloned() {
            if let Some(cell) = self.cell_map.get(&cell_id) {
                match cell {
                    Cell::Code(_) => {
                        self.execute_cell(cell_id, window, cx);
                    }
                    Cell::Markdown(markdown_cell) => {
                        if markdown_cell.read(cx).is_editing() {
                            markdown_cell.update(cx, |cell, cx| {
                                cell.run(cx);
                            });
                        }
                    }
                    Cell::Raw(_) => {}
                }
            }
        }

        let is_last_cell = self.selected_cell_index == self.cell_count().saturating_sub(1);
        if is_last_cell {
            self.add_code_block(window, cx);
            self.enter_command_mode(window, cx);
        } else {
            self.advance_in_command_mode(window, cx);
        }
    }

    fn enter_edit_mode(&mut self, _: &EnterEditMode, window: &mut Window, cx: &mut Context<Self>) {
        self.notebook_mode = NotebookMode::Edit;
        if let Some(cell_id) = self.cell_order.get(self.selected_cell_index) {
            if let Some(cell) = self.cell_map.get(cell_id) {
                match cell {
                    Cell::Code(code_cell) => {
                        let editor = code_cell.read(cx).editor().clone();
                        window.focus(&editor.focus_handle(cx), cx);
                    }
                    Cell::Markdown(markdown_cell) => {
                        markdown_cell.update(cx, |cell, cx| {
                            cell.set_editing(true);
                            cx.notify();
                        });
                        let editor = markdown_cell.read(cx).editor().clone();
                        window.focus(&editor.focus_handle(cx), cx);
                    }
                    Cell::Raw(_) => {}
                }
            }
        }
        cx.notify();
    }

    fn enter_command_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notebook_mode = NotebookMode::Command;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn handle_enter_command_mode(
        &mut self,
        _: &EnterCommandMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.enter_command_mode(window, cx);
    }

    /// Advances to the next cell while staying in command mode (used by RunAndAdvance and shift-enter).
    fn advance_in_command_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.cell_count();
        if count == 0 {
            return;
        }
        if self.selected_cell_index < count - 1 {
            self.selected_cell_index += 1;
            self.cell_list
                .scroll_to_reveal_item(self.selected_cell_index);
        }
        self.notebook_mode = NotebookMode::Command;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    // Discussion can be done on this default implementation
    /// Moves focus to the next cell editor (used when already in edit mode).
    fn move_to_next_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.cell_order.is_empty() && self.selected_cell_index < self.cell_order.len() - 1 {
            self.selected_cell_index += 1;
            // focus the new cell's editor
            if let Some(cell_id) = self.cell_order.get(self.selected_cell_index) {
                if let Some(cell) = self.cell_map.get(cell_id) {
                    match cell {
                        Cell::Code(code_cell) => {
                            let editor = code_cell.read(cx).editor();
                            window.focus(&editor.focus_handle(cx), cx);
                        }
                        Cell::Markdown(markdown_cell) => {
                            // Don't auto-enter edit mode for next markdown cell
                            // Just select it
                        }
                        Cell::Raw(_) => {}
                    }
                }
            }
            cx.notify();
        } else {
            // in the end, could optionally create a new cell
            // For now, just stay on the current cell
        }
    }

    fn open_notebook(&mut self, _: &OpenNotebook, _window: &mut Window, _cx: &mut Context<Self>) {
        println!("Open notebook triggered");
    }

    fn move_cell_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // SUZURI: see `cell_history`.
        self.begin_cells_change(cx);
        println!("Move cell up triggered");
        if self.selected_cell_index > 0 {
            self.cell_order
                .swap(self.selected_cell_index, self.selected_cell_index - 1);
            self.selected_cell_index -= 1;
            cx.notify();
        }
    }

    fn move_cell_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // SUZURI: see `cell_history`.
        self.begin_cells_change(cx);
        println!("Move cell down triggered");
        if !self.cell_order.is_empty() && self.selected_cell_index < self.cell_order.len() - 1 {
            self.cell_order
                .swap(self.selected_cell_index, self.selected_cell_index + 1);
            self.selected_cell_index += 1;
            cx.notify();
        }
    }

    fn delete_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // SUZURI: see `cell_history`.
        self.begin_cells_change(cx);
        if self.cell_order.is_empty() {
            return;
        }
        let index = self.selected_cell_index.min(self.cell_order.len() - 1);
        let cell_id = self.cell_order.remove(index);
        self.cell_map.remove(&cell_id);
        self.cell_list.splice(index..index + 1, 0);

        if self.cell_order.is_empty() {
            self.selected_cell_index = 0;
        } else {
            self.selected_cell_index = index.min(self.cell_order.len() - 1);
            self.cell_list
                .scroll_to_reveal_item(self.selected_cell_index);
        }
        self.notebook_mode = NotebookMode::Command;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn insert_cell_at_current_position(&mut self, cell_id: CellId, cell: Cell) {
        let insert_index = if self.cell_order.is_empty() {
            0
        } else {
            self.selected_cell_index + 1
        };
        self.cell_order.insert(insert_index, cell_id.clone());
        self.cell_map.insert(cell_id, cell);
        self.selected_cell_index = insert_index;
        self.cell_list.splice(insert_index..insert_index, 1);
        self.cell_list.scroll_to_reveal_item(insert_index);
    }

    fn add_markdown_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // SUZURI: see `cell_history`.
        self.begin_cells_change(cx);
        let new_cell_id: CellId = Uuid::new_v4().into();
        let languages = self.languages.clone();
        let metadata: nbformat::v4::CellMetadata =
            serde_json::from_str("{}").expect("empty object should parse");

        let markdown_cell = cx.new(|cx| {
            super::MarkdownCell::new(
                new_cell_id.clone(),
                metadata,
                String::new(),
                languages,
                window,
                cx,
            )
        });

        cx.subscribe(
            &markdown_cell,
            move |_this, cell, event: &MarkdownCellEvent, cx| match event {
                MarkdownCellEvent::FinishedEditing | MarkdownCellEvent::Run(_) => {
                    cell.update(cx, |cell, cx| {
                        cell.reparse_markdown(cx);
                    });
                }
            },
        )
        .detach();

        let cell_id_for_editor = new_cell_id.clone();
        let editor = markdown_cell.read(cx).editor().clone();
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Focused = event {
                this.select_cell_by_id(&cell_id_for_editor, cx);
            }
        })
        .detach();

        self.insert_cell_at_current_position(new_cell_id, Cell::Markdown(markdown_cell.clone()));
        markdown_cell.update(cx, |cell, cx| {
            cell.set_editing(true);
            cx.notify();
        });
        let editor = markdown_cell.read(cx).editor().clone();
        window.focus(&editor.focus_handle(cx), cx);
        self.notebook_mode = NotebookMode::Edit;
        cx.notify();
    }

    fn add_code_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // SUZURI: see `cell_history`.
        self.begin_cells_change(cx);
        let new_cell_id: CellId = Uuid::new_v4().into();
        let languages = self.languages.clone();
        let notebook_language = self.notebook_language.clone();
        let metadata: nbformat::v4::CellMetadata =
            serde_json::from_str("{}").expect("empty object should parse");

        let code_cell = cx.new(|cx| {
            super::CodeCell::new(
                super::CellSource::None,
                new_cell_id.clone(),
                metadata,
                String::new(),
                languages,
                notebook_language,
                window,
                cx,
            )
        });

        let cell_id_for_run = new_cell_id.clone();
        cx.subscribe_in(
            &code_cell,
            window,
            move |this, _cell, event, window, cx| match event {
                CellEvent::Run(cell_id) => this.execute_cell(cell_id.clone(), window, cx),
                CellEvent::FocusedIn(_) => this.select_cell_by_id(&cell_id_for_run, cx),
            },
        )
        .detach();

        let cell_id_for_editor = new_cell_id.clone();
        let editor = code_cell.read(cx).editor().clone();
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Focused = event {
                this.select_cell_by_id(&cell_id_for_editor, cx);
            }
        })
        .detach();

        self.insert_cell_at_current_position(new_cell_id, Cell::Code(code_cell.clone()));
        let editor = code_cell.read(cx).editor().clone();
        window.focus(&editor.focus_handle(cx), cx);
        self.notebook_mode = NotebookMode::Edit;
        cx.notify();
    }

    fn cell_count(&self) -> usize {
        self.cell_map.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_cell_index
    }

    fn select_cell_by_id(&mut self, cell_id: &CellId, cx: &mut Context<Self>) {
        if let Some(index) = self.cell_order.iter().position(|id| id == cell_id) {
            self.selected_cell_index = index;
            self.notebook_mode = NotebookMode::Edit;
            cx.notify();
        }
    }

    pub fn set_selected_index(
        &mut self,
        index: usize,
        jump_to_index: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // let previous_index = self.selected_cell_index;
        self.selected_cell_index = index;
        let current_index = self.selected_cell_index;

        // in the future we may have some `on_cell_change` event that we want to fire here

        if jump_to_index {
            self.jump_to_cell(current_index, window, cx);
        }
    }

    fn select_next(
        &mut self,
        _: &menu::SelectNext,
        selection_mode: SelectionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.cell_count();
        if count > 0 {
            let index = self.selected_index();
            let ix = if index == count - 1 {
                count - 1
            } else {
                index + 1
            };
            self.set_selected_index(ix, true, window, cx);

            if selection_mode == SelectionMode::SelectAndMove
                && let Some(cell) = self.get_selected_cell()
            {
                cell.move_to(MovementDirection::Start, window, cx);
            }

            cx.notify();
        }
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        selection_mode: SelectionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.cell_count();
        if count > 0 {
            let index = self.selected_index();
            let ix = if index == 0 { 0 } else { index - 1 };
            self.set_selected_index(ix, true, window, cx);

            if selection_mode == SelectionMode::SelectAndMove
                && let Some(cell) = self.get_selected_cell()
            {
                cell.move_to(MovementDirection::End, window, cx);
            }

            cx.notify();
        }
    }

    pub fn select_first(
        &mut self,
        _: &menu::SelectFirst,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.cell_count();
        if count > 0 {
            self.set_selected_index(0, true, window, cx);
            cx.notify();
        }
    }

    pub fn select_last(
        &mut self,
        _: &menu::SelectLast,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.cell_count();
        if count > 0 {
            self.set_selected_index(count - 1, true, window, cx);
            cx.notify();
        }
    }

    fn jump_to_cell(&mut self, index: usize, _window: &mut Window, _cx: &mut Context<Self>) {
        self.cell_list.scroll_to_reveal_item(index);
    }

    fn button_group(window: &mut Window, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap(DynamicSpacing::Base04.rems(cx))
            .items_center()
            .w(px(CONTROL_SIZE + 4.0))
            .overflow_hidden()
            .rounded(px(5.))
            .bg(cx.theme().colors().title_bar_background)
            .p_px()
            .border_1()
            .border_color(cx.theme().colors().border)
    }

    fn render_notebook_control(
        id: impl Into<SharedString>,
        icon: IconName,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> IconButton {
        let id: ElementId = ElementId::Name(id.into());
        IconButton::new(id, icon).width(px(CONTROL_SIZE))
    }

    fn render_notebook_controls(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_outputs = self.has_outputs(window, cx);

        v_flex()
            .max_w(px(CONTROL_SIZE + 4.0))
            .items_center()
            .gap(DynamicSpacing::Base16.rems(cx))
            .justify_between()
            .flex_none()
            .h_full()
            .py(DynamicSpacing::Base12.px(cx))
            .child(
                v_flex()
                    .gap(DynamicSpacing::Base08.rems(cx))
                    .child(
                        Self::button_group(window, cx)
                            .child(
                                Self::render_notebook_control(
                                    "run-all-cells",
                                    IconName::PlayFilled,
                                    window,
                                    cx,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::for_action("Execute all cells", &RunAll, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.run_cells(window, cx);
                                    },
                                )),
                            )
                            .child(
                                Self::render_notebook_control(
                                    "clear-all-outputs",
                                    IconName::ListX,
                                    window,
                                    cx,
                                )
                                .disabled(!has_outputs)
                                .tooltip(move |window, cx| {
                                    Tooltip::for_action("Clear all outputs", &ClearOutputs, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.clear_outputs(window, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        Self::button_group(window, cx)
                            .child(
                                Self::render_notebook_control(
                                    "move-cell-up",
                                    IconName::ArrowUp,
                                    window,
                                    cx,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::for_action("Move cell up", &MoveCellUp, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.move_cell_up(window, cx);
                                    },
                                )),
                            )
                            .child(
                                Self::render_notebook_control(
                                    "move-cell-down",
                                    IconName::ArrowDown,
                                    window,
                                    cx,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::for_action("Move cell down", &MoveCellDown, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.move_cell_down(window, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        Self::button_group(window, cx)
                            .child(
                                Self::render_notebook_control(
                                    "new-markdown-cell",
                                    IconName::Plus,
                                    window,
                                    cx,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::for_action("Add markdown block", &AddMarkdownBlock, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.add_markdown_block(window, cx);
                                    },
                                )),
                            )
                            .child(
                                Self::render_notebook_control(
                                    "new-code-cell",
                                    IconName::Code,
                                    window,
                                    cx,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::for_action("Add code block", &AddCodeBlock, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.add_code_block(window, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        Self::button_group(window, cx).child(
                            Self::render_notebook_control(
                                "delete-cell",
                                IconName::Trash,
                                window,
                                cx,
                            )
                            .disabled(self.cell_order.is_empty())
                            .tooltip(move |window, cx| {
                                Tooltip::for_action("Delete cell", &DeleteCell, cx)
                            })
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.delete_cell(window, cx);
                                },
                            )),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .gap(DynamicSpacing::Base08.rems(cx))
                    .items_center()
                    .child(
                        // SUZURI: see `run_control`.
                        self.render_more_menu(window, cx),
                    )
                    .child(Self::button_group(window, cx).child({
                        let kernel_status = self.kernel.status();
                        let (icon, icon_color) = match &kernel_status {
                            KernelStatus::Idle => (IconName::ReplNeutral, Color::Success),
                            KernelStatus::Busy => (IconName::ReplNeutral, Color::Warning),
                            KernelStatus::Starting => (IconName::ReplNeutral, Color::Muted),
                            KernelStatus::Error => (IconName::ReplNeutral, Color::Error),
                            KernelStatus::ShuttingDown => (IconName::ReplNeutral, Color::Muted),
                            KernelStatus::Shutdown => (IconName::ReplNeutral, Color::Disabled),
                            KernelStatus::Restarting => (IconName::ReplNeutral, Color::Warning),
                        };
                        let kernel_name = self
                            .kernel_specification
                            .as_ref()
                            .map(|spec| spec.name().to_string())
                            .unwrap_or_else(|| "Select Kernel".to_string());
                        IconButton::new("repl", icon)
                            .icon_color(icon_color)
                            .tooltip(move |window, cx| {
                                Tooltip::text(format!(
                                    "{} ({}). Click to change kernel.",
                                    kernel_name,
                                    kernel_status.to_string()
                                ))(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.kernel_picker_handle.toggle(window, cx);
                            }))
                    })),
            )
    }

    fn render_kernel_status_bar(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let kernel_status = self.kernel.status();
        let kernel_name = self
            .kernel_specification
            .as_ref()
            .map(|spec| spec.name().to_string())
            .unwrap_or_else(|| "Select Kernel".to_string());

        let (status_icon, status_color) = match &kernel_status {
            KernelStatus::Idle => (IconName::Circle, Color::Success),
            KernelStatus::Busy => (IconName::ArrowCircle, Color::Warning),
            KernelStatus::Starting => (IconName::ArrowCircle, Color::Muted),
            KernelStatus::Error => (IconName::XCircle, Color::Error),
            KernelStatus::ShuttingDown => (IconName::ArrowCircle, Color::Muted),
            KernelStatus::Shutdown => (IconName::Circle, Color::Muted),
            KernelStatus::Restarting => (IconName::ArrowCircle, Color::Warning),
        };

        let is_spinning = matches!(
            kernel_status,
            KernelStatus::Busy
                | KernelStatus::Starting
                | KernelStatus::ShuttingDown
                | KernelStatus::Restarting
        );

        let status_icon_element = if is_spinning {
            Icon::new(status_icon)
                .size(IconSize::Small)
                .color(status_color)
                .with_rotate_animation(2)
                .into_any_element()
        } else {
            Icon::new(status_icon)
                .size(IconSize::Small)
                .color(status_color)
                .into_any_element()
        };

        let worktree_id = self.worktree_id;
        let kernel_picker_handle = self.kernel_picker_handle.clone();
        let view = cx.entity().downgrade();

        h_flex()
            .w_full()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .justify_between()
            .bg(cx.theme().colors().status_bar_background)
            .child(
                KernelSelector::new(
                    Box::new(move |spec: KernelSpecification, window, cx| {
                        // SUZURI: mirror the toolbar REPL menu, which installs
                        // `ipykernel` when the chosen environment lacks it. Without this
                        // the picker lists such environments (dimmed, labelled
                        // "ipykernel not installed") but selecting one just fails to
                        // launch, and the notebook offers no way to fix it — the toolbar
                        // menu that normally does is hidden for `.ipynb`, whose buffer has
                        // no language.
                        if spec.has_ipykernel() {
                            if let Some(view) = view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.change_kernel(spec, window, cx);
                                });
                            }
                            return;
                        }

                        let view = view.clone();
                        crate::repl_editor::install_ipykernel_with(
                            spec,
                            window,
                            cx,
                            move |spec, window, cx| {
                                if let Some(view) = view.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.change_kernel(spec, window, cx);
                                    });
                                }
                            },
                        );
                    }),
                    worktree_id,
                    Button::new("kernel-selector", kernel_name.clone())
                        .label_size(LabelSize::Small)
                        .start_icon(
                            Icon::new(status_icon)
                                .size(IconSize::Small)
                                .color(status_color),
                        ),
                    Tooltip::text(format!(
                        "Kernel: {} ({}). Click to change.",
                        kernel_name,
                        kernel_status.to_string()
                    )),
                )
                .with_handle(kernel_picker_handle)
                // The store's list is a snapshot from when the notebook opened, so an
                // environment created since (say, `uv sync` in a terminal) would never
                // appear until the tab was reopened. Rescan whenever the picker opens.
                .on_open(Rc::new({
                    let project = self.project.clone();
                    // SUZURI: `cells_awaiting_kernel`; see `run_control`.
                    let cells_awaiting_kernel = self.cells_awaiting_kernel.clone();
                    move |_window, cx| {
                        cells_awaiting_kernel.clear();
                        Self::refresh_kernelspecs(&project, worktree_id, cx)
                    }
                })),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        IconButton::new("restart-kernel", IconName::RotateCw)
                            .icon_size(IconSize::Small)
                            .tooltip(|window, cx| {
                                Tooltip::for_action("Restart Kernel", &RestartKernel, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restart_kernel(&RestartKernel, window, cx);
                            })),
                    )
                    .child(
                        IconButton::new("interrupt-kernel", IconName::Stop)
                            .icon_size(IconSize::Small)
                            .disabled(!matches!(kernel_status, KernelStatus::Busy))
                            .tooltip(|window, cx| {
                                Tooltip::for_action("Interrupt Kernel", &InterruptKernel, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.interrupt_kernel(&InterruptKernel, window, cx);
                            })),
                    ),
            )
    }

    fn cell_list(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        // SUZURI: begin. A vertical scrollbar that follows the editor's `scrollbar.show` setting.
        use ui::WithScrollbar as _;
        div()
            .size_full()
            .child(
                list(self.cell_list.clone(), move |index, window, cx| {
                    view.update(cx, |this, cx| {
                        let cell_id = &this.cell_order[index];
                        let cell = this.cell_map.get(cell_id).unwrap();
                        this.render_cell(index, cell, window, cx).into_any_element()
                    })
                })
                .size_full(),
            )
            .custom_scrollbars(
                ui::Scrollbars::for_settings::<editor::EditorSettingsScrollbarProxy>()
                    .show_along(ui::ScrollAxes::Vertical)
                    .tracked_scroll_handle(&self.cell_list),
                window,
                cx,
            )
        // SUZURI: end
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(Label::new("This notebook is empty.").color(Color::Muted))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("empty-state-add-code", "Add code cell")
                            .start_icon(Icon::new(IconName::Code))
                            .key_binding(KeyBinding::for_action_in(
                                &AddCodeBlock,
                                &self.focus_handle,
                                cx,
                            ))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_code_block(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("empty-state-add-markdown", "Add markdown cell")
                            .style(ButtonStyle::Subtle)
                            .start_icon(Icon::new(IconName::FileMarkdown))
                            .key_binding(KeyBinding::for_action_in(
                                &AddMarkdownBlock,
                                &self.focus_handle,
                                cx,
                            ))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_markdown_block(window, cx)
                            })),
                    ),
            )
    }

    fn cell_position(&self, index: usize) -> CellPosition {
        match index {
            0 => CellPosition::First,
            index if index == self.cell_count() - 1 => CellPosition::Last,
            _ => CellPosition::Middle,
        }
    }

    fn render_cell(
        &self,
        index: usize,
        cell: &Cell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cell_position = self.cell_position(index);

        let is_selected = index == self.selected_cell_index;

        match cell {
            Cell::Code(cell) => {
                cell.update(cx, |cell, _cx| {
                    cell.set_selected(is_selected)
                        .set_cell_position(cell_position);
                });
                cell.clone().into_any_element()
            }
            Cell::Markdown(cell) => {
                cell.update(cx, |cell, _cx| {
                    cell.set_selected(is_selected)
                        .set_cell_position(cell_position);
                });
                cell.clone().into_any_element()
            }
            Cell::Raw(cell) => {
                cell.update(cx, |cell, _cx| {
                    cell.set_selected(is_selected)
                        .set_cell_position(cell_position);
                });
                cell.clone().into_any_element()
            }
        }
    }
}

impl Render for NotebookEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut key_context = KeyContext::new_with_defaults(cx.platform_info().os);
        key_context.add("NotebookEditor");
        key_context.set(
            "notebook_mode",
            match self.notebook_mode {
                NotebookMode::Command => "command",
                NotebookMode::Edit => "edit",
            },
        );

        v_flex()
            .size_full()
            .key_context(key_context)
            .track_focus(&self.focus_handle)
            // SUZURI: begin. See `cell_history`.
            .capture_action(cx.listener(|this, _: &editor::actions::Undo, window, cx| {
                this.capture_history_action(cell_history::HistoryDirection::Undo, window, cx)
            }))
            .capture_action(cx.listener(|this, _: &editor::actions::Redo, window, cx| {
                this.capture_history_action(cell_history::HistoryDirection::Redo, window, cx)
            }))
            // SUZURI: end
            .on_action(cx.listener(|this, _: &OpenNotebook, window, cx| {
                this.open_notebook(&OpenNotebook, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ClearOutputs, window, cx| this.clear_outputs(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Run, window, cx| this.run_current_cell(&Run, window, cx)),
            )
            .on_action(
                cx.listener(|this, action, window, cx| this.run_and_advance(action, window, cx)),
            )
            .on_action(cx.listener(|this, _: &RunAll, window, cx| this.run_cells(window, cx)))
            .on_action(
                cx.listener(|this, _: &MoveCellUp, window, cx| this.move_cell_up(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveCellDown, window, cx| this.move_cell_down(window, cx)),
            )
            .on_action(cx.listener(|this, _: &AddMarkdownBlock, window, cx| {
                this.add_markdown_block(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &AddCodeBlock, window, cx| this.add_code_block(window, cx)),
            )
            .on_action(cx.listener(|this, _: &DeleteCell, window, cx| this.delete_cell(window, cx)))
            .on_action(
                cx.listener(|this, action, window, cx| this.enter_edit_mode(action, window, cx)),
            )
            .on_action(cx.listener(|this, action, window, cx| {
                this.handle_enter_command_mode(action, window, cx)
            }))
            .on_action(cx.listener(|this, action, window, cx| {
                this.select_next(action, SelectionMode::SelectOnly, window, cx)
            }))
            .on_action(cx.listener(|this, action, window, cx| {
                this.select_previous(action, SelectionMode::SelectOnly, window, cx)
            }))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(|this, _: &MoveDown, window, cx| {
                this.select_next(
                    &Default::default(),
                    SelectionMode::SelectAndMove,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &MoveUp, window, cx| {
                this.select_previous(
                    &Default::default(),
                    SelectionMode::SelectAndMove,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &NotebookMoveDown, window, cx| {
                let Some(cell) = this.get_selected_cell() else {
                    return;
                };

                let Some(editor) = cell.editor(cx).cloned() else {
                    return;
                };

                let is_at_last_line = editor.update(cx, |editor, cx| {
                    let display_snapshot = editor.display_snapshot(cx);
                    let selections = editor.selections.all_display(&display_snapshot);
                    if let Some(selection) = selections.last() {
                        let head = selection.head();
                        let cursor_row = head.row();
                        let max_row = display_snapshot.max_point().row();

                        cursor_row >= max_row
                    } else {
                        false
                    }
                });

                if is_at_last_line {
                    this.select_next(
                        &Default::default(),
                        SelectionMode::SelectAndMove,
                        window,
                        cx,
                    );
                } else {
                    editor.update(cx, |editor, cx| {
                        editor.move_down(&Default::default(), window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &NotebookMoveUp, window, cx| {
                let Some(cell) = this.get_selected_cell() else {
                    return;
                };

                let Some(editor) = cell.editor(cx).cloned() else {
                    return;
                };

                let is_at_first_line = editor.update(cx, |editor, cx| {
                    let display_snapshot = editor.display_snapshot(cx);
                    let selections = editor.selections.all_display(&display_snapshot);
                    if let Some(selection) = selections.first() {
                        let head = selection.head();
                        let cursor_row = head.row();

                        cursor_row.0 == 0
                    } else {
                        false
                    }
                });

                if is_at_first_line {
                    this.select_previous(
                        &Default::default(),
                        SelectionMode::SelectAndMove,
                        window,
                        cx,
                    );
                } else {
                    editor.update(cx, |editor, cx| {
                        editor.move_up(&Default::default(), window, cx);
                    });
                }
            }))
            .on_action(
                cx.listener(|this, action, window, cx| this.restart_kernel(action, window, cx)),
            )
            .on_action(
                cx.listener(|this, action, window, cx| this.interrupt_kernel(action, window, cx)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .w_full()
                    .h_full()
                    .gap_2()
                    // SUZURI: keep the cell controls off the pane's right edge.
                    .pr_2()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .child(if self.cell_order.is_empty() {
                                self.render_empty_state(cx).into_any_element()
                            } else {
                                self.cell_list(window, cx).into_any_element()
                            }),
                    )
                    .child(self.render_notebook_controls(window, cx)),
            )
            .child(self.render_kernel_status_bar(window, cx))
    }
}

impl Focusable for NotebookEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

// Intended to be a NotebookBuffer
pub struct NotebookItem {
    project_path: ProjectPath,
    languages: Arc<LanguageRegistry>,
    // Raw notebook data
    notebook: nbformat::v4::Notebook,
    // Store our version of the notebook in memory (cell_order, cell_map)
    id: ProjectEntryId,
    // SUZURI: begin. See `disk_sync`.
    buffer: Entity<language::Buffer>,
    synced_version: clock::Global,
    // SUZURI: end
}

impl project::ProjectItem for NotebookItem {
    fn try_open(
        project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Entity<Self>>>> {
        let path = path.clone();
        let project = project.clone();
        let languages = project.read(cx).languages().clone();

        // For single-file worktrees the relative path is empty, so fall back
        // to the absolute path to detect notebooks opened directly.
        let abs_path = project.read(cx).absolute_path(&path, cx);
        let is_notebook = path.path.extension().unwrap_or_default() == NOTEBOOK_EXTENSION
            || abs_path
                .as_ref()
                .and_then(|abs_path| abs_path.extension())
                .is_some_and(|extension| extension == NOTEBOOK_EXTENSION);

        if is_notebook {
            Some(cx.spawn(async move |cx| {
                // todo: watch for changes to the file
                let buffer = project
                    .update(cx, |project, cx| project.open_buffer(path.clone(), cx))
                    .await?;
                let file_content = buffer.read_with(cx, |buffer, _| buffer.text());

                let notebook = if file_content.trim().is_empty() {
                    nbformat::v4::Notebook {
                        nbformat: 4,
                        nbformat_minor: 5,
                        cells: vec![],
                        metadata: serde_json::from_str("{}").unwrap(),
                    }
                } else {
                    let notebook = match nbformat::parse_notebook(&file_content) {
                        Ok(nb) => nb,
                        Err(_) => {
                            // Pre-process to ensure IDs exist
                            let mut json: serde_json::Value = serde_json::from_str(&file_content)?;
                            if let Some(cells) =
                                json.get_mut("cells").and_then(|c| c.as_array_mut())
                            {
                                for cell in cells {
                                    if cell.get("id").is_none() {
                                        cell["id"] =
                                            serde_json::Value::String(Uuid::new_v4().to_string());
                                    }
                                }
                            }
                            let file_content = serde_json::to_string(&json)?;
                            nbformat::parse_notebook(&file_content)?
                        }
                    };

                    upgrade_notebook(notebook)?
                };

                let id = project
                    .update(cx, |project, cx| {
                        project.entry_for_path(&path, cx).map(|entry| entry.id)
                    })
                    .context("Entry not found")?;

                // SUZURI: `buffer` and `synced_version`; see `disk_sync`.
                Ok(cx.new(|cx| NotebookItem {
                    project_path: path,
                    languages,
                    notebook,
                    id,
                    synced_version: buffer.read(cx).version(),
                    buffer,
                }))
            }))
        } else {
            None
        }
    }

    fn entry_id(&self, cx: &App) -> Option<ProjectEntryId> {
        // SUZURI: a deleted file has no entry, which keeps autosave from bringing it back.
        let file = self.buffer.read(cx).file();
        if file.is_some_and(|file| file.disk_state().is_deleted()) {
            return None;
        }
        Some(self.id)
    }

    fn project_path(&self, _: &App) -> Option<ProjectPath> {
        Some(self.project_path.clone())
    }

    fn is_dirty(&self) -> bool {
        // TODO: Track if notebook metadata or structure has changed
        false
    }
}

impl NotebookItem {
    pub fn language_name(&self) -> Option<String> {
        self.notebook
            .metadata
            .language_info
            .as_ref()
            .map(|l| l.name.clone())
            .or(self
                .notebook
                .metadata
                .kernelspec
                .as_ref()
                .and_then(|spec| spec.language.clone()))
    }

    pub fn notebook_language(&self) -> impl Future<Output = Option<Arc<Language>>> + use<> {
        let language_name = self.language_name();
        let languages = self.languages.clone();

        async move {
            if let Some(language_name) = language_name {
                languages.language_for_name(&language_name).await.ok()
            } else {
                None
            }
        }
    }
}

impl EventEmitter<()> for NotebookItem {}

// SUZURI: see `autosave`.
impl EventEmitter<autosave::NotebookEditorEvent> for NotebookEditor {}

// pub struct NotebookControls {
//     pane_focused: bool,
//     active_item: Option<Box<dyn ItemHandle>>,
//     // subscription: Option<Subscription>,
// }

// impl NotebookControls {
//     pub fn new() -> Self {
//         Self {
//             pane_focused: false,
//             active_item: Default::default(),
//             // subscription: Default::default(),
//         }
//     }
// }

// impl EventEmitter<ToolbarItemEvent> for NotebookControls {}

// impl Render for NotebookControls {
//     fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
//         div().child("notebook controls")
//     }
// }

// impl ToolbarItemView for NotebookControls {
//     fn set_active_pane_item(
//         &mut self,
//         active_pane_item: Option<&dyn workspace::ItemHandle>,
//         window: &mut Window, cx: &mut Context<Self>,
//     ) -> workspace::ToolbarItemLocation {
//         cx.notify();
//         self.active_item = None;

//         let Some(item) = active_pane_item else {
//             return ToolbarItemLocation::Hidden;
//         };

//         ToolbarItemLocation::PrimaryLeft
//     }

//     fn pane_focus_update(&mut self, pane_focused: bool, _window: &mut Window, _cx: &mut Context<Self>) {
//         self.pane_focused = pane_focused;
//     }
// }

impl Item for NotebookEditor {
    // SUZURI: see `autosave`.
    type Event = autosave::NotebookEditorEvent;

    fn can_split(&self) -> bool {
        true
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<workspace::WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>>
    where
        Self: Sized,
    {
        Task::ready(Some(cx.new(|cx| {
            Self::new(self.project.clone(), self.notebook_item.clone(), window, cx)
        })))
    }

    fn buffer_kind(&self, _: &App) -> workspace::item::ItemBufferKind {
        workspace::item::ItemBufferKind::Singleton
    }

    fn for_each_project_item(
        &self,
        cx: &App,
        f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem),
    ) {
        f(self.notebook_item.entity_id(), self.notebook_item.read(cx))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        self.notebook_item
            .read(cx)
            .project_path
            .path
            .file_name()
            .map(|s| s.to_string())
            .unwrap_or_default()
            .into()
    }

    fn tab_content(&self, params: TabContentParams, window: &Window, cx: &App) -> AnyElement {
        Label::new(self.tab_content_text(params.detail.unwrap_or(0), cx))
            .single_line()
            .color(params.text_color())
            .when(params.preview, |this| this.italic())
            .into_any_element()
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(IconName::Book.into())
    }

    fn show_toolbar(&self) -> bool {
        false
    }

    // TODO
    fn pixel_position_of_cursor(&self, _: &App) -> Option<Point<Pixels>> {
        None
    }

    // TODO
    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        None
    }

    fn set_nav_history(
        &mut self,
        _: workspace::ItemNavHistory,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) {
        // TODO
    }

    fn can_save(&self, _cx: &App) -> bool {
        true
    }

    fn save(
        &mut self,
        _options: SaveOptions,
        project: Entity<Project>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        // SUZURI: `track_save`; see `autosave`.
        let save = self.save_impl(SaveDestination::CurrentPath, project, cx);
        self.track_save(save, cx)
    }

    fn save_as(
        &mut self,
        project: Entity<Project>,
        path: ProjectPath,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        // SUZURI: `track_save`; see `autosave`.
        let save = self.save_impl(SaveDestination::NewPath(path), project, cx);
        self.track_save(save, cx)
    }

    fn reload(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        // SUZURI: upstream's body reloads from a buffer it never refreshes, and the
        // cells it creates cannot be run.
        self.reload_from_disk(project, window, cx)
    }

    // SUZURI: begin. See `disk_sync`.
    fn has_conflict(&self, cx: &App) -> bool {
        self.is_out_of_sync(cx)
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(ItemEvent::UpdateTab);
        if let autosave::NotebookEditorEvent::Edited = event {
            f(ItemEvent::Edit);
        }
    }
    // SUZURI: end

    fn is_dirty(&self, cx: &App) -> bool {
        // SUZURI: the last condition; see `disk_sync`.
        self.has_structural_changes() || self.has_content_changes(cx) || self.has_unsaved_run(cx)
    }
}

impl ProjectItem for NotebookEditor {
    type Item = NotebookItem;

    fn for_project_item(
        project: Entity<Project>,
        _pane: Option<&Pane>,
        item: Entity<Self::Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(project, item, window, cx)
    }
}

/// The kernel a notebook starts with on open: the one named in its metadata,
/// which is either the kernel it last ran on here (launching writes the kernel's
/// name into the notebook) or an installed Jupyter kernel it was saved with.
/// Anything else is a guess the user did not make. Starting the project's
/// `.venv` for a notebook that says only the generic `python3`, as most tools
/// write, ran code in an environment nobody chose, so the notebook waits on
/// "Select Kernel" instead and running a cell opens the picker.
fn default_kernel_specification(
    store: &ReplStore,
    worktree_id: WorktreeId,
    notebook_kernel_name: Option<&str>,
) -> Option<KernelSpecification> {
    let notebook_kernel_name = notebook_kernel_name?;
    store
        .kernel_specifications_for_worktree(worktree_id)
        .filter(|spec| spec.has_ipykernel())
        .find(|spec| spec.name().as_ref() == notebook_kernel_name)
        .cloned()
}

impl KernelSession for NotebookEditor {
    fn route(&mut self, message: &JupyterMessage, window: &mut Window, cx: &mut Context<Self>) {
        // Handle kernel status updates (these are broadcast to all)
        // SUZURI: a kernel says it is starting once, and then nothing until it is sent a
        // request. By the time that is read the kernel is connected and ready, so taking
        // it at its word left the notebook on "Starting" until a cell was run.
        if let JupyterMessageContent::Status(status) = &message.content
            && !matches!(
                status.execution_state,
                jupyter_protocol::ExecutionState::Starting
            )
        {
            self.kernel.set_execution_state(&status.execution_state);
            cx.notify();
        }

        if let JupyterMessageContent::KernelInfoReply(reply) = &message.content {
            self.kernel.set_kernel_info(reply);

            if let Ok(language_info) = serde_json::from_value::<nbformat::v4::LanguageInfo>(
                serde_json::to_value(&reply.language_info).unwrap(),
            ) {
                self.notebook_item.update(cx, |item, cx| {
                    item.notebook.metadata.language_info = Some(language_info);
                    cx.emit(());
                });
            }
            cx.notify();
        }

        // SUZURI: see `run_control`. Any cell can update what another one has shown.
        if let JupyterMessageContent::UpdateDisplayData(update) = &message.content {
            self.update_display(update, window, cx);
            return;
        }

        // Handle cell-specific messages
        if let Some(parent_header) = &message.parent_header {
            if let Some(cell_id) = self.execution_requests.get(&parent_header.msg_id) {
                if let Some(Cell::Code(cell)) = self.cell_map.get(cell_id) {
                    cell.update(cx, |cell, cx| {
                        cell.handle_message(message, window, cx);
                    });
                    // SUZURI: see `autosave`.
                    let still_running = cell.read(cx).is_executing();
                    self.outputs_changed(still_running, cx);
                }
            }
        }
    }

    fn kernel_errored(&mut self, error_message: String, cx: &mut Context<Self>) {
        self.kernel = Kernel::ErroredLaunch(error_message);
        cx.notify();
    }
}

fn upgrade_notebook(notebook: nbformat::Notebook) -> anyhow::Result<nbformat::v4::Notebook> {
    match notebook {
        nbformat::Notebook::V4(notebook) => Ok(notebook),
        nbformat::Notebook::V4QuirksMode(notebook) => {
            log::warn!("Repairing notebook cell IDs: {:?}", notebook.quirks());
            Ok(notebook.repair())
        }
        nbformat::Notebook::Legacy(notebook) => nbformat::upgrade_legacy_notebook(notebook),
        nbformat::Notebook::V3(notebook) => nbformat::upgrade_v3_notebook(notebook),
        _ => anyhow::bail!("Unsupported notebook format"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feature_flags::FeatureFlag as _;
    use gpui::{TestAppContext, VisualTestContext};
    use jupyter_protocol::{ExecutionState, KernelInfoReply};
    use std::sync::atomic::{AtomicBool, Ordering};

    // SUZURI: contract test. `init` only registers `NotebookEditor` as the handler for
    // `.ipynb` when this resolves true, and in a release build `enabled_for_all` is the
    // only input that can make it so — staff rules do not apply and settings overrides
    // are themselves staff-gated. If an upstream merge drops the fork's
    // `enabled_for_all` override, notebooks silently fall back to opening as raw JSON
    // with no error anywhere. Fail loudly here instead.
    //
    // When upstream enables notebooks by default, delete this along with the override.
    // SUZURI: `init` runs during app startup, which may be before `FeatureFlagStore`
    // is installed as a global. `has_flag` must still resolve true then, via the
    // `has_flag_default` fallback — otherwise registration is skipped for the whole
    // process lifetime and `.ipynb` silently opens as a language-less JSON buffer,
    // because the `observe_flag` path in `init` never fires without a store either.
    #[gpui::test]
    fn suzuri_notebook_flag_resolves_before_the_store_exists(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(
                cx.try_global::<feature_flags::FeatureFlagStore>().is_none(),
                "precondition: this test is about the no-store path"
            );
            assert!(
                cx.has_flag::<NotebookFeatureFlag>(),
                "notebooks must resolve on before the feature flag store exists"
            );
        });
    }

    #[test]
    fn suzuri_notebooks_are_enabled_without_a_feature_flag() {
        assert!(
            NotebookFeatureFlag::enabled_for_all(),
            "Suzuri opens .ipynb as notebooks in release builds; \
             restore `enabled_for_all` on NotebookFeatureFlag in crates/feature_flags/src/flags.rs"
        );
    }

    use project::{FakeFs, Project, ProjectItem as _};
    use serde_json::json;
    use settings::SettingsStore;
    use util::path;
    use util::rel_path::rel_path;

    const NOTEBOOK_WITH_ONE_CODE_CELL: &str = r#"{
        "metadata": {
            "kernelspec": {
                "display_name": "Python 3",
                "language": "python",
                "name": "python3"
            },
            "language_info": {
                "name": "python"
            }
        },
        "nbformat": 4,
        "nbformat_minor": 5,
        "cells": [
            {
                "cell_type": "code",
                "id": "cell-one",
                "metadata": {},
                "execution_count": null,
                "outputs": [],
                "source": ["print('hello')"]
            }
        ]
    }"#;

    const NOTEBOOK_WITHOUT_A_KERNEL: &str = r#"{
        "metadata": {},
        "nbformat": 4,
        "nbformat_minor": 5,
        "cells": [
            {
                "cell_type": "code",
                "id": "cell-one",
                "metadata": {},
                "execution_count": null,
                "outputs": [],
                "source": ["print('hello')"]
            }
        ]
    }"#;

    #[test]
    fn test_upgrade_notebook_repairs_missing_cell_ids() -> anyhow::Result<()> {
        let mut value: serde_json::Value = serde_json::from_str(NOTEBOOK_WITH_ONE_CODE_CELL)?;
        value["cells"][0]
            .as_object_mut()
            .context("cell is not an object")?
            .remove("id");
        let notebook = nbformat::parse_notebook(&serde_json::to_string(&value)?)?;
        assert!(matches!(notebook, nbformat::Notebook::V4QuirksMode(_)));
        let repaired = upgrade_notebook(notebook)?;
        let serialized = nbformat::serialize_notebook(&nbformat::Notebook::V4(repaired))?;
        assert!(matches!(
            nbformat::parse_notebook(&serialized)?,
            nbformat::Notebook::V4(_)
        ));
        let saved: serde_json::Value = serde_json::from_str(&serialized)?;
        assert_eq!(saved["cells"][0]["source"], value["cells"][0]["source"]);
        assert!(
            saved["cells"][0]["id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        );
        Ok(())
    }

    #[test]
    fn test_upgrade_notebook_preserves_cell_ids() -> anyhow::Result<()> {
        let notebook = upgrade_notebook(nbformat::parse_notebook(NOTEBOOK_WITH_ONE_CODE_CELL)?)?;
        let value = serde_json::to_value(notebook)?;
        assert_eq!(value["cells"][0]["id"], "cell-one");
        Ok(())
    }

    /// Opens the one-cell notebook with a kernel whose interpreter doesn't exist,
    /// simulating a machine where Python isn't installed properly. The returned
    /// editor has already launched that kernel, so it is still starting and will
    /// eventually fail.
    async fn notebook_with_missing_interpreter(
        cx: &mut TestAppContext,
    ) -> (Entity<NotebookEditor>, &mut VisualTestContext) {
        let missing_interpreter = path!("/nonexistent/python3");
        let broken_spec = KernelSpecification::Jupyter(LocalKernelSpecification {
            name: "python3".to_string(),
            path: PathBuf::from(missing_interpreter),
            kernelspec: JupyterKernelspec {
                argv: vec![
                    missing_interpreter.to_string(),
                    "-m".to_string(),
                    "ipykernel_launcher".to_string(),
                    "-f".to_string(),
                    "{connection_file}".to_string(),
                ],
                display_name: "Python 3".to_string(),
                language: "python".to_string(),
                interrupt_mode: None,
                metadata: None,
                env: None,
            },
        });
        open_test_notebook(NOTEBOOK_WITH_ONE_CODE_CELL, Some(broken_spec), cx).await
    }

    /// Opens a notebook and, when `chosen_kernel` is given, picks it through the
    /// same call the kernel picker makes. Kernel discovery cannot be faked: it
    /// runs the real `python` to find Jupyter's data directories.
    async fn open_test_notebook<'a>(
        notebook_json: &str,
        chosen_kernel: Option<KernelSpecification>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<NotebookEditor>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/notebooks"), json!({ "test.ipynb": notebook_json }))
            .await;

        let project = Project::test(fs.clone(), [path!("/notebooks").as_ref()], cx).await;
        cx.update(|cx| ReplStore::init(fs.clone(), cx));

        let worktree_id = project.read_with(cx, |project, cx| {
            project.worktrees(cx).next().unwrap().read(cx).id()
        });

        let notebook_item = cx
            .update(|cx| {
                NotebookItem::try_open(
                    &project,
                    &ProjectPath {
                        worktree_id,
                        path: rel_path("test.ipynb").into(),
                    },
                    cx,
                )
                .expect("ipynb files should be openable as notebooks")
            })
            .await
            .expect("notebook should parse");

        // Don't render the notebook UI itself: its animated kernel status icon
        // schedules a new frame on every render, which makes `run_until_parked`
        // spin forever in tests. The editor entity is created inside an empty
        // window instead; we are testing execution behavior, not rendering.
        let cx = cx.add_empty_window();

        // Launching a kernel probes real TCP ports on localhost, which the
        // deterministic test scheduler cannot drive.
        cx.executor().allow_parking();

        let editor = cx.update(|window, cx| {
            cx.new(|cx| NotebookEditor::new(project.clone(), notebook_item, window, cx))
        });

        if let Some(chosen_kernel) = chosen_kernel {
            editor.update_in(cx, |editor, window, cx| {
                editor.change_kernel(chosen_kernel, window, cx);
            });
        }

        (editor, cx)
    }

    /// Stands in for a launched kernel so a test can observe it being killed
    /// without spawning a real interpreter.
    #[derive(Debug)]
    struct FakeRunningKernel {
        killed: Arc<AtomicBool>,
        request_tx: futures::channel::mpsc::Sender<JupyterMessage>,
        stdin_tx: futures::channel::mpsc::Sender<JupyterMessage>,
        working_directory: PathBuf,
        execution_state: ExecutionState,
        kernel_info: Option<KernelInfoReply>,
    }

    impl FakeRunningKernel {
        fn new(killed: Arc<AtomicBool>) -> Self {
            Self {
                killed,
                request_tx: futures::channel::mpsc::channel(1).0,
                stdin_tx: futures::channel::mpsc::channel(1).0,
                working_directory: PathBuf::from("/"),
                execution_state: ExecutionState::Idle,
                kernel_info: None,
            }
        }
    }

    impl crate::kernels::RunningKernel for FakeRunningKernel {
        fn request_tx(&self) -> futures::channel::mpsc::Sender<JupyterMessage> {
            self.request_tx.clone()
        }

        fn stdin_tx(&self) -> futures::channel::mpsc::Sender<JupyterMessage> {
            self.stdin_tx.clone()
        }

        fn working_directory(&self) -> &PathBuf {
            &self.working_directory
        }

        fn execution_state(&self) -> &ExecutionState {
            &self.execution_state
        }

        fn set_execution_state(&mut self, state: ExecutionState) {
            self.execution_state = state;
        }

        fn kernel_info(&self) -> Option<&KernelInfoReply> {
            self.kernel_info.as_ref()
        }

        fn set_kernel_info(&mut self, info: KernelInfoReply) {
            self.kernel_info = Some(info);
        }

        fn force_shutdown(&mut self, _window: &mut Window, _cx: &mut App) -> Task<Result<()>> {
            self.kill();
            Task::ready(Ok(()))
        }

        fn kill(&mut self) {
            self.killed.store(true, Ordering::SeqCst);
        }
    }

    /// The launch task of a kernel that is still starting. Panics if it already
    /// resolved.
    fn pending_kernel(
        editor: &Entity<NotebookEditor>,
        cx: &mut VisualTestContext,
    ) -> Shared<Task<()>> {
        editor.read_with(cx, |editor, _| match &editor.kernel {
            Kernel::StartingKernel(task) => task.clone(),
            _ => panic!("kernel should still be starting"),
        })
    }

    fn code_cell(
        editor: &Entity<NotebookEditor>,
        cx: &mut VisualTestContext,
    ) -> Entity<crate::notebook::CodeCell> {
        editor.read_with(cx, |editor, _| {
            let cell_id = editor.cell_order.first().expect("notebook has one cell");
            match editor.cell_map.get(cell_id) {
                Some(Cell::Code(cell)) => cell.clone(),
                _ => panic!("expected a code cell"),
            }
        })
    }

    /// When the configured interpreter doesn't exist (e.g. Python isn't installed),
    /// running a cell must not leave it stuck in the executing state. It should
    /// instead surface the kernel launch error as an error output on the cell.
    #[gpui::test]
    async fn test_run_cell_with_missing_interpreter_shows_error(cx: &mut TestAppContext) {
        let (editor, cx) = notebook_with_missing_interpreter(cx).await;

        // Creating the editor launches the kernel. Wait for the actual launch
        // task, which fails because the interpreter cannot be spawned.
        pending_kernel(&editor, cx).await;

        editor.read_with(cx, |editor, _| {
            assert!(
                matches!(editor.kernel, Kernel::ErroredLaunch(_)),
                "kernel launch should fail, instead status is: {}",
                editor.kernel.status().to_string()
            );
        });

        // Run the (only) cell via the production action handler.
        editor.update_in(cx, |editor, window, cx| {
            editor.run_current_cell(&Run, window, cx);
        });

        editor.read_with(cx, |editor, cx| {
            let cell_id = editor.cell_order.first().expect("notebook has one cell");
            let Some(Cell::Code(cell)) = editor.cell_map.get(cell_id) else {
                panic!("expected a code cell");
            };
            let cell = cell.read(cx);

            assert!(
                !cell.is_executing(),
                "cell must not be stuck in the executing state when the kernel is not running"
            );

            let nbformat::v4::Cell::Code { outputs, .. } = cell.to_nbformat_cell(cx) else {
                panic!("expected a code cell");
            };
            match outputs.as_slice() {
                [nbformat::v4::Output::Error(error)] => {
                    assert_eq!(error.ename, "Kernel Error");
                    let traceback = error.traceback.join("\n");
                    assert!(
                        traceback.contains("the kernel failed to launch"),
                        "error output should explain why the cell could not run, got: {traceback}"
                    );
                }
                other => panic!("expected a single error output, got: {other:?}"),
            }
        });
    }

    fn python_env(name: &str, in_worktree: bool, has_ipykernel: bool) -> KernelSpecification {
        KernelSpecification::PythonEnv(crate::kernels::PythonEnvKernelSpecification {
            name: name.to_string(),
            path: PathBuf::from(format!("/{name}/bin/python")),
            venv_path: None,
            kernelspec: JupyterKernelspec {
                argv: Vec::new(),
                display_name: name.to_string(),
                language: "python".to_string(),
                interrupt_mode: None,
                metadata: None,
                env: None,
            },
            has_ipykernel,
            can_install_ipykernel: true,
            in_worktree,
            environment_kind: None,
        })
    }

    fn jupyter_kernel(name: &str) -> KernelSpecification {
        KernelSpecification::Jupyter(LocalKernelSpecification {
            name: name.to_string(),
            path: PathBuf::from(format!("/kernels/{name}")),
            kernelspec: JupyterKernelspec {
                argv: Vec::new(),
                display_name: name.to_string(),
                language: "python".to_string(),
                interrupt_mode: None,
                metadata: None,
                env: None,
            },
        })
    }

    fn default_kernel_name(
        specs: Vec<KernelSpecification>,
        selected: Option<KernelSpecification>,
        notebook_kernel_name: Option<&str>,
        cx: &mut TestAppContext,
    ) -> Option<String> {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
        });
        let worktree_id = WorktreeId::from_usize(1);
        let store = cx.new(|cx| ReplStore::new(FakeFs::new(cx.background_executor().clone()), cx));
        store.update(cx, |store, cx| {
            store.set_kernel_specs_for_testing(specs, cx);
            if let Some(selected) = selected {
                store.set_active_kernelspec(worktree_id, selected, cx);
            }
        });
        store.read_with(cx, |store, _| {
            default_kernel_specification(store, worktree_id, notebook_kernel_name)
                .map(|spec| spec.name().to_string())
        })
    }

    /// Most tools save a notebook with the generic `python3`, which says nothing
    /// about which environment to use. Starting the project's `.venv` or the
    /// worktree's last pick for it ran code in an environment nobody chose.
    #[gpui::test]
    fn test_default_kernel_does_not_guess_for_a_generic_name(cx: &mut TestAppContext) {
        let specs = vec![
            python_env("global", false, true),
            python_env("project", true, true),
            jupyter_kernel("other"),
        ];
        let selected = python_env("project", true, true);
        assert_eq!(
            default_kernel_name(specs, Some(selected), Some("python3"), cx),
            None
        );
    }

    #[gpui::test]
    fn test_default_kernel_starts_the_named_jupyter_kernel(cx: &mut TestAppContext) {
        let specs = vec![
            python_env("project", true, true),
            jupyter_kernel("other"),
            jupyter_kernel("course"),
        ];
        assert_eq!(
            default_kernel_name(specs, None, Some("course"), cx).as_deref(),
            Some("course")
        );
    }

    /// Launching writes the kernel's name into the notebook, so a notebook run
    /// here before reopens on the same environment.
    #[gpui::test]
    fn test_default_kernel_reopens_the_environment_it_last_ran_on(cx: &mut TestAppContext) {
        let specs = vec![
            python_env("global", false, true),
            python_env("Python 3.14 (course; uv)", true, true),
        ];
        assert_eq!(
            default_kernel_name(specs, None, Some("Python 3.14 (course; uv)"), cx).as_deref(),
            Some("Python 3.14 (course; uv)")
        );
    }

    /// An environment that has since lost ipykernel would fail to start.
    #[gpui::test]
    fn test_default_kernel_skips_a_named_environment_without_ipykernel(cx: &mut TestAppContext) {
        let specs = vec![python_env("project", true, false)];
        assert_eq!(default_kernel_name(specs, None, Some("project"), cx), None);
    }

    #[gpui::test]
    fn test_default_kernel_is_none_for_a_notebook_without_one(cx: &mut TestAppContext) {
        let specs = vec![python_env("project", true, true), jupyter_kernel("python3")];
        let selected = python_env("global", false, true);
        assert_eq!(default_kernel_name(specs, Some(selected), None, cx), None);
    }

    /// With no suitable kernel, nothing is launched and the notebook says so,
    /// instead of starting a `python3` that could not run.
    #[gpui::test]
    async fn test_notebook_without_a_suitable_kernel_asks_for_one(cx: &mut TestAppContext) {
        let (editor, cx) = open_test_notebook(NOTEBOOK_WITH_ONE_CODE_CELL, None, cx).await;

        pending_kernel(&editor, cx).await;
        cx.run_until_parked();

        editor.read_with(cx, |editor, _| {
            assert!(
                matches!(editor.kernel, Kernel::Shutdown),
                "no kernel should be launched, instead status is: {}",
                editor.kernel.status().to_string()
            );
            assert!(editor.kernel_specification.is_none());
        });

        editor.update_in(cx, |editor, window, cx| {
            editor.run_current_cell(&Run, window, cx);
        });

        let cell = code_cell(&editor, cx);
        cell.read_with(cx, |cell, cx| {
            assert!(!cell.is_executing());
            let nbformat::v4::Cell::Code { outputs, .. } = cell.to_nbformat_cell(cx) else {
                panic!("expected a code cell");
            };
            match outputs.as_slice() {
                [nbformat::v4::Output::Error(error)] => {
                    let traceback = error.traceback.join("\n");
                    assert!(
                        traceback.contains("no kernel is selected"),
                        "the cell should ask for a kernel, got: {traceback}"
                    );
                }
                other => panic!("expected a single error output, got: {other:?}"),
            }
        });
    }

    /// A notebook saved without a kernel opens on "Select Kernel" at once, rather
    /// than showing a kernel starting while environments are discovered.
    #[gpui::test]
    async fn test_notebook_saved_without_a_kernel_waits_for_a_choice(cx: &mut TestAppContext) {
        let (editor, cx) = open_test_notebook(NOTEBOOK_WITHOUT_A_KERNEL, None, cx).await;

        editor.read_with(cx, |editor, cx| {
            assert!(
                matches!(editor.kernel, Kernel::Shutdown),
                "no kernel should be launched, instead status is: {}",
                editor.kernel.status().to_string()
            );
            assert!(editor.kernel_specification.is_none());
            assert!(
                editor
                    .notebook_item
                    .read(cx)
                    .notebook
                    .metadata
                    .kernelspec
                    .is_none(),
                "the notebook must not be stamped with a kernel the user did not choose"
            );
        });
    }

    /// A kernel takes seconds to start and a notebook is typically run as soon as
    /// it opens, so a cell run while the kernel is still starting must be queued
    /// until the launch resolves. Rejecting it outright dropped the execution: the
    /// cell reported "the kernel is still starting" and never ran, even though the
    /// kernel came up moments later.
    #[gpui::test]
    async fn test_run_cell_while_kernel_is_starting_queues_the_execution(cx: &mut TestAppContext) {
        let (editor, cx) = notebook_with_missing_interpreter(cx).await;

        let pending = pending_kernel(&editor, cx);

        editor.update_in(cx, |editor, window, cx| {
            editor.run_current_cell(&Run, window, cx);
        });

        let cell = code_cell(&editor, cx);
        cell.read_with(cx, |cell, _| {
            assert!(
                cell.is_executing(),
                "a cell run while the kernel is starting should be queued, not rejected"
            );
            assert!(
                !cell.has_outputs(),
                "queueing must not report an error output while the kernel is still starting"
            );
        });

        // The launch fails here because the interpreter cannot be spawned. What
        // matters is that the queued request was re-dispatched rather than dropped,
        // so the cell ends up with the launch failure instead of hanging.
        pending.await;
        cx.run_until_parked();

        cell.read_with(cx, |cell, cx| {
            assert!(
                !cell.is_executing(),
                "the queued cell must not be left spinning once the kernel launch resolves"
            );

            let nbformat::v4::Cell::Code { outputs, .. } = cell.to_nbformat_cell(cx) else {
                panic!("expected a code cell");
            };
            match outputs.as_slice() {
                [nbformat::v4::Output::Error(error)] => {
                    let traceback = error.traceback.join("\n");
                    assert!(
                        traceback.contains("the kernel failed to launch"),
                        "the queued request should be re-dispatched to the resolved kernel, got: {traceback}"
                    );
                }
                other => panic!("expected a single error output, got: {other:?}"),
            }
        });
    }

    /// A kernel runs in its own process session, so nothing reaps it when the app
    /// exits, and entities are not dropped on quit, so the kernel's own `Drop`
    /// never runs either. Without an explicit shutdown the interpreter outlived
    /// Zed, holding its environment's memory until killed by hand.
    #[gpui::test]
    async fn test_kernel_is_killed_when_the_app_quits(cx: &mut TestAppContext) {
        let (editor, cx) = notebook_with_missing_interpreter(cx).await;

        let killed = Arc::new(AtomicBool::new(false));
        editor.update(cx, |editor, _| {
            editor.kernel = Kernel::RunningKernel(Box::new(FakeRunningKernel::new(killed.clone())));
        });

        // Quit through the real shutdown path so the `on_app_quit` registration is
        // exercised. `cx.cx` is the underlying app context: `VisualTestContext`'s
        // own `update` goes through the window, which shutdown has already torn
        // down by the time it returns.
        cx.cx.update(|cx| cx.shutdown());

        assert!(
            killed.load(Ordering::SeqCst),
            "quitting the app must shut the notebook's kernel down"
        );
    }

    /// SUZURI: `starting` can be read after the kernel is connected, and nothing follows
    /// it until a cell is run.
    #[gpui::test]
    async fn suzuri_late_starting_message_leaves_the_kernel_ready(cx: &mut TestAppContext) {
        let (editor, cx) = notebook_with_missing_interpreter(cx).await;
        let kernel = FakeRunningKernel::new(Arc::new(AtomicBool::new(false)));
        editor.update_in(cx, |editor, window, cx| {
            editor.kernel = Kernel::RunningKernel(Box::new(kernel));
            let starting: JupyterMessage = jupyter_protocol::Status::starting().into();
            editor.route(&starting, window, cx);
            assert!(matches!(editor.kernel.status(), KernelStatus::Idle));
            let busy: JupyterMessage = jupyter_protocol::Status::busy().into();
            editor.route(&busy, window, cx);
            assert!(matches!(editor.kernel.status(), KernelStatus::Busy));
        });
    }

    /// Opening a notebook as a single file (its own worktree) leaves the
    /// worktree-relative path empty, so only the absolute path carries the
    /// `.ipynb` extension. `try_open` must still recognize it as a notebook.
    #[gpui::test]
    async fn test_open_single_file_notebook(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/notebooks"),
            json!({ "single.ipynb": NOTEBOOK_WITH_ONE_CODE_CELL }),
        )
        .await;

        let project =
            Project::test(fs.clone(), [path!("/notebooks/single.ipynb").as_ref()], cx).await;
        cx.update(|cx| ReplStore::init(fs.clone(), cx));

        let project_path = project.read_with(cx, |project, cx| {
            let worktree = project.worktrees(cx).next().unwrap();
            let worktree = worktree.read(cx);
            assert!(
                worktree.is_single_file(),
                "opening a bare .ipynb should create a single-file worktree"
            );
            ProjectPath {
                worktree_id: worktree.id(),
                path: worktree.root_entry().unwrap().path.clone(),
            }
        });

        assert!(
            project_path.path.extension().is_none(),
            "single-file worktree relative path should have no extension"
        );

        let notebook_item = cx
            .update(|cx| {
                NotebookItem::try_open(&project, &project_path, cx)
                    .expect("single-file .ipynb should open as a notebook")
            })
            .await
            .expect("notebook should parse");

        notebook_item.read_with(cx, |item, _| {
            assert_eq!(item.notebook.cells.len(), 1);
        });
    }

    /// Relative paths in a cell, like `pd.read_csv("train.csv")`, must resolve
    /// next to the notebook, as they do in Jupyter and VS Code, not at the
    /// worktree root.
    #[gpui::test]
    async fn suzuri_kernel_starts_in_the_notebook_directory(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/course"),
            json!({
                "lectures": {
                    "09-decision-tree": {
                        "basics.ipynb": NOTEBOOK_WITH_ONE_CODE_CELL,
                        "train.csv": "",
                    },
                },
                "top.ipynb": NOTEBOOK_WITH_ONE_CODE_CELL,
            }),
        )
        .await;
        cx.update(|cx| ReplStore::init(fs.clone(), cx));

        let cases = [
            (
                path!("/course"),
                "lectures/09-decision-tree/basics.ipynb",
                path!("/course/lectures/09-decision-tree"),
            ),
            (path!("/course"), "top.ipynb", path!("/course")),
            (
                path!("/course/lectures/09-decision-tree/basics.ipynb"),
                "",
                path!("/course/lectures/09-decision-tree"),
            ),
        ];

        for (project_root, notebook_path, expected_directory) in cases {
            let project = Project::test(fs.clone(), [project_root.as_ref()], cx).await;
            let worktree_id = project.read_with(cx, |project, cx| {
                project.worktrees(cx).next().unwrap().read(cx).id()
            });

            // Launching the kernel must fail harmlessly instead of spawning a real
            // interpreter.
            let missing_interpreter = path!("/nonexistent/python3");
            let broken_spec = KernelSpecification::Jupyter(LocalKernelSpecification {
                name: "python3".to_string(),
                path: PathBuf::from(missing_interpreter),
                kernelspec: JupyterKernelspec {
                    argv: vec![missing_interpreter.to_string()],
                    display_name: "Python 3".to_string(),
                    language: "python".to_string(),
                    interrupt_mode: None,
                    metadata: None,
                    env: None,
                },
            });
            cx.update(|cx| {
                ReplStore::global(cx).update(cx, |store, cx| {
                    store.set_active_kernelspec(worktree_id, broken_spec, cx);
                })
            });

            let notebook_item = cx
                .update(|cx| {
                    NotebookItem::try_open(
                        &project,
                        &ProjectPath {
                            worktree_id,
                            path: rel_path(notebook_path).into(),
                        },
                        cx,
                    )
                    .expect("ipynb files should be openable as notebooks")
                })
                .await
                .expect("notebook should parse");

            let window_cx = cx.add_empty_window();
            window_cx.executor().allow_parking();
            let editor = window_cx.update(|window, cx| {
                cx.new(|cx| NotebookEditor::new(project.clone(), notebook_item, window, cx))
            });

            let working_directory =
                window_cx.update(|_, cx| editor.read(cx).kernel_working_directory(cx));
            assert_eq!(
                working_directory,
                PathBuf::from(expected_directory),
                "kernel directory for {notebook_path:?} in {project_root:?}"
            );
        }
    }

    /// Notebooks must be saved through the project rather than through the
    /// client's own filesystem, otherwise a remote notebook's path is resolved
    /// against the local machine and the save fails.
    #[gpui::test]
    async fn test_save_goes_through_the_project(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/notebooks"),
            json!({ "test.ipynb": NOTEBOOK_WITH_ONE_CODE_CELL }),
        )
        .await;

        let project = Project::test(fs.clone(), [path!("/notebooks").as_ref()], cx).await;
        cx.update(|cx| ReplStore::init(fs.clone(), cx));

        let project_path = project.read_with(cx, |project, cx| ProjectPath {
            worktree_id: project.worktrees(cx).next().unwrap().read(cx).id(),
            path: rel_path("test.ipynb").into(),
        });

        let notebook_item = cx
            .update(|cx| {
                NotebookItem::try_open(&project, &project_path, cx)
                    .expect("ipynb files should be openable as notebooks")
            })
            .await
            .expect("notebook should parse");

        // Held across the save: a save that bypasses the project writes the file
        // behind this buffer's back, leaving it stale.
        let buffer = project
            .update(cx, |project, cx| {
                project.open_buffer(project_path.clone(), cx)
            })
            .await
            .expect("notebook buffer should open");

        // Rendering the notebook animates the kernel status icon, which makes
        // `run_until_parked` spin forever; only the editor entity is needed here.
        let cx = cx.add_empty_window();
        let notebook_editor = cx.update(|window, cx| {
            cx.new(|cx| NotebookEditor::new(project.clone(), notebook_item, window, cx))
        });

        let cell_editor = notebook_editor.read_with(cx, |notebook_editor, cx| {
            let cell_id = notebook_editor
                .cell_order
                .first()
                .expect("notebook has one cell");
            let Some(Cell::Code(cell)) = notebook_editor.cell_map.get(cell_id) else {
                panic!("expected a code cell");
            };
            cell.read(cx).editor().clone()
        });
        cell_editor.update_in(cx, |cell_editor, window, cx| {
            cell_editor.set_text("print('goodbye')", window, cx);
        });

        notebook_editor
            .update_in(cx, |notebook_editor, window, cx| {
                notebook_editor.save(SaveOptions::default(), project.clone(), window, cx)
            })
            .await
            .expect("saving the notebook should succeed");

        let saved = String::from_utf8(
            fs.read_file_sync(path!("/notebooks/test.ipynb"))
                .expect("notebook should still exist"),
        )
        .expect("notebook should be valid UTF-8");
        assert!(
            saved.contains("print('goodbye')"),
            "the edited cell should be written to the notebook, got: {saved}"
        );

        buffer.read_with(cx, |buffer, _| {
            assert_eq!(
                buffer.text(),
                saved,
                "the project's buffer should hold the saved notebook"
            );
            assert!(!buffer.is_dirty(), "saving should leave the buffer clean");
        });
    }
}
