//! Creating a notebook from the menus. A notebook is opened from a file, so unlike
//! New File this writes the file first.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, InteractiveElement as _, Window};
use project::{Project, ProjectPath};
use project_panel::ProjectPanel;
use util::rel_path::RelPath;
use uuid::Uuid;
use workspace::{Workspace, notifications::DetachAndPromptErr as _};
use zed_actions::notebook::{EnterEditMode, NewNotebook};

use super::{NOTEBOOK_EXTENSION, NotebookEditor};

pub(super) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        // Attached per render, and only while there is a folder to write to, so the
        // menu item greys out where a notebook cannot be created.
        workspace.register_action_renderer(|div, workspace, _window, cx| {
            if !has_writable_folder(workspace.project().read(cx), cx) {
                return div;
            }
            div.on_action(cx.listener(|workspace, _: &NewNotebook, window, cx| {
                create_and_open(workspace, window, cx);
            }))
        });
    })
    .detach();
}

fn has_writable_folder(project: &Project, cx: &App) -> bool {
    !project.is_read_only(cx)
        && project
            .visible_worktrees(cx)
            .any(|worktree| !worktree.read(cx).is_single_file())
}

fn create_and_open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let selected = workspace
        .panel::<ProjectPanel>(cx)
        .and_then(|panel| panel.read(cx).selected_entry_project_path(cx));
    let active = workspace
        .active_item(cx)
        .and_then(|item| item.project_path(cx));
    let project = workspace.project().clone();
    let Some(folder) = target_folder(project.read(cx), [selected, active], cx) else {
        return;
    };

    cx.spawn_in(window, async move |workspace, cx| {
        let path = create_notebook(&project, folder, cx).await?;
        let item = workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_path(path, None, true, window, cx)
            })?
            .await?;
        if let Some(notebook) = item.downcast::<NotebookEditor>() {
            notebook.update_in(cx, |notebook, window, cx| {
                notebook.enter_edit_mode(&EnterEditMode, window, cx);
            })?;
        }
        anyhow::Ok(())
    })
    .detach_and_prompt_err("Failed to create the notebook", window, cx, |_, _, _| None);
}

/// The folder of the first of `candidates` that is in an open folder, or else the
/// first open folder.
fn target_folder(
    project: &Project,
    candidates: [Option<ProjectPath>; 2],
    cx: &App,
) -> Option<ProjectPath> {
    let folder_of = |path: ProjectPath| {
        let worktree = project.worktree_for_id(path.worktree_id, cx)?;
        let worktree = worktree.read(cx);
        if !worktree.is_visible() || worktree.is_single_file() {
            return None;
        }
        if worktree.entry_for_path(&path.path)?.is_dir() {
            return Some(path);
        }
        Some(ProjectPath {
            worktree_id: path.worktree_id,
            path: path.path.parent()?.into(),
        })
    };

    candidates
        .into_iter()
        .flatten()
        .find_map(folder_of)
        .or_else(|| {
            let worktree = project
                .visible_worktrees(cx)
                .find(|worktree| !worktree.read(cx).is_single_file())?;
            Some(ProjectPath {
                worktree_id: worktree.read(cx).id(),
                path: RelPath::empty().into(),
            })
        })
}

async fn create_notebook(
    project: &Entity<Project>,
    folder: ProjectPath,
    cx: &mut AsyncApp,
) -> Result<ProjectPath> {
    let worktree = project
        .read_with(cx, |project, cx| {
            project.worktree_for_id(folder.worktree_id, cx)
        })
        .context("the folder is no longer open")?;

    let mut number = 0;
    let path = loop {
        // Named as Jupyter names them: Untitled, Untitled1, Untitled2.
        let suffix = if number == 0 {
            String::new()
        } else {
            number.to_string()
        };
        number += 1;
        let file_name = format!("Untitled{suffix}.{NOTEBOOK_EXTENSION}");
        let path: Arc<RelPath> = folder.path.join(RelPath::from_unix_str(&file_name)?).into();

        // Creating an entry overwrites whatever is there, and the worktree does not
        // list every file (excluded ones, or ones it has yet to notice), so the disk
        // is asked as well.
        let listed = worktree.read_with(cx, |worktree, _| worktree.entry_for_path(&path).is_some());
        if listed {
            continue;
        }
        let on_disk = project
            .update(cx, |project, cx| {
                let abs_path = worktree.read(cx).absolutize(&path);
                project.resolve_abs_path(&abs_path.to_string_lossy(), cx)
            })
            .await
            .is_some();
        if !on_disk {
            break path;
        }
    };

    let contents = blank_notebook()?;
    worktree
        .update(cx, |worktree, cx| {
            worktree.create_entry(path.clone(), false, Some(contents), cx)
        })
        .await?;
    Ok(ProjectPath {
        worktree_id: folder.worktree_id,
        path,
    })
}

/// One empty Python cell. No kernel is named: a named one starts as soon as the
/// notebook opens, in an environment the user did not choose (see
/// `default_kernel_specification`).
fn blank_notebook() -> Result<Vec<u8>> {
    super::autosave::to_json(&serde_json::json!({
        "cells": [{
            "cell_type": "code",
            "execution_count": null,
            "id": Uuid::new_v4().to_string(),
            "metadata": {},
            "outputs": [],
            "source": [],
        }],
        "metadata": { "language_info": { "name": "python" } },
        "nbformat": 4,
        "nbformat_minor": 5,
    }))
    .map(String::into_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Focusable as _, TestAppContext, VisualTestContext};
    use project::FakeFs;
    use serde_json::json;
    use settings::SettingsStore;
    use util::{path, rel_path::rel_path};
    use workspace::MultiWorkspace;

    use crate::notebook::Cell;
    use crate::repl_store::ReplStore;

    async fn project_with(
        tree: serde_json::Value,
        cx: &mut TestAppContext,
    ) -> (Arc<FakeFs>, Entity<Project>) {
        // An open notebook looks for Python environments on another thread.
        cx.executor().allow_parking();
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            super::super::init(cx);
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/notes"), tree).await;
        let project = Project::test(fs.clone(), [path!("/notes").as_ref()], cx).await;
        cx.update(|cx| ReplStore::init(fs.clone(), cx));
        (fs, project)
    }

    fn path_in(project: &Entity<Project>, path: &str, cx: &mut TestAppContext) -> ProjectPath {
        project.read_with(cx, |project, cx| ProjectPath {
            worktree_id: project.worktrees(cx).next().unwrap().read(cx).id(),
            path: rel_path(path).into(),
        })
    }

    #[gpui::test]
    async fn test_new_notebook_never_overwrites_a_file(cx: &mut TestAppContext) {
        let (fs, project) =
            project_with(json!({ "work": { "Untitled.ipynb": "listed" } }), cx).await;
        // On disk, but not yet noticed by the worktree.
        fs.pause_events();
        fs.insert_file(path!("/notes/work/Untitled1.ipynb"), b"unlisted".to_vec())
            .await;

        let folder = path_in(&project, "work", cx);
        let created = create_notebook(&project, folder, &mut cx.to_async())
            .await
            .unwrap();

        assert_eq!(created.path.as_unix_str(), "work/Untitled2.ipynb");
        let read = |path: &str| String::from_utf8(fs.read_file_sync(path).unwrap()).unwrap();
        assert_eq!(read(path!("/notes/work/Untitled.ipynb")), "listed");
        assert_eq!(read(path!("/notes/work/Untitled1.ipynb")), "unlisted");
        nbformat::parse_notebook(&read(path!("/notes/work/Untitled2.ipynb")))
            .expect("a new notebook should be valid on disk before it is edited");
    }

    #[gpui::test]
    async fn test_new_notebook_goes_beside_the_selected_file(cx: &mut TestAppContext) {
        let (_, project) = project_with(json!({ "work": { "a.md": "" }, "b.md": "" }), cx).await;
        let selected = |path: Option<&str>, cx: &mut TestAppContext| {
            let candidate = path.map(|path| path_in(&project, path, cx));
            project
                .read_with(cx, |project, cx| {
                    target_folder(project, [None, candidate], cx)
                })
                .unwrap()
                .path
                .as_unix_str()
                .to_string()
        };
        assert_eq!(selected(Some("work"), cx), "work");
        assert_eq!(selected(Some("work/a.md"), cx), "work");
        assert_eq!(selected(Some("b.md"), cx), "");
        assert_eq!(selected(Some("gone.md"), cx), "");
        assert_eq!(selected(None, cx), "");
    }

    #[gpui::test]
    async fn test_new_notebook_opens_with_the_cursor_in_its_cell(cx: &mut TestAppContext) {
        let (_, project) = project_with(json!({}), cx).await;
        let window =
            cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = window
            .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
            .unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.is_action_available(&NewNotebook, cx));
        });

        cx.dispatch_action(NewNotebook);
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            let notebook = workspace
                .active_item(cx)
                .and_then(|item| item.downcast::<NotebookEditor>())
                .expect("the new notebook should be open");
            let notebook = notebook.read(cx);
            assert_eq!(notebook.cell_order.len(), 1);
            let Some(Cell::Code(cell)) = notebook.cell_map.get(&notebook.cell_order[0]) else {
                panic!("expected a code cell");
            };
            assert!(cell.read(cx).editor().focus_handle(cx).is_focused(window));
            assert_eq!(
                notebook.notebook_item.read(cx).language_name().as_deref(),
                Some("python")
            );
        });
    }

    #[gpui::test]
    async fn test_new_notebook_is_unavailable_without_a_folder(cx: &mut TestAppContext) {
        let (fs, _) = project_with(json!({ "a.md": "" }), cx).await;
        let project = Project::test(fs, [path!("/notes/a.md").as_ref()], cx).await;
        let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(!window.is_action_available(&NewNotebook, cx));
        });
    }
}
