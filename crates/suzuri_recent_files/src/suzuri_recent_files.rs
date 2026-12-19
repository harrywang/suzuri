//! File → Open Recent File: the files opened lately in any window, including
//! those outside every project. Adapted from Zeo's "Open Recent File" patch by
//! lucascouts (https://github.com/zeo-workspace/zeo-patches, GPL-3.0-or-later).

mod persistence;
#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use fs::Fs;
use fuzzy_nucleo::{
    MaxResults, StringMatch, StringMatchCandidate, StringMatchOptions, match_strings,
};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Task,
    TaskExt, WeakEntity, Window, actions,
};
use picker::{Picker, PickerDelegate};
use ui::{HighlightedLabel, ListItem, ListItemSpacing, prelude::*};
use util::{ResultExt, paths::PathExt};
use workspace::{
    ModalView, OpenOptions, OpenVisible, SerializedWorkspaceLocation, Workspace, WorkspaceDb,
};

use persistence::RecentFilesDb;

actions!(
    projects,
    [
        /// Lists the files opened lately in any window, most recent first.
        OpenRecentFile,
        /// Clears the list of recently opened files.
        ClearRecentFiles,
    ]
);

pub fn init(cx: &mut App) {
    cx.observe_new(register_workspace).detach();
}

fn register_workspace(
    workspace: &mut Workspace,
    _window: Option<&mut Window>,
    cx: &mut Context<Workspace>,
) {
    workspace.register_action(|workspace, _: &OpenRecentFile, window, cx| {
        RecentFiles::toggle(workspace, window, cx);
    });
    workspace.register_action(|_, _: &ClearRecentFiles, _, cx| {
        let files_db = RecentFilesDb::global(cx);
        db::write_and_log(cx, move || async move { files_db.clear().await });
    });

    cx.subscribe_self(|workspace, event: &workspace::Event, cx| {
        if matches!(event, workspace::Event::ActiveItemChanged)
            && let Some(abs_path) = active_local_file(workspace, cx)
        {
            record_file(abs_path, cx);
        }
    })
    .detach();
}

/// A remote project's paths name files on another machine, which could not be
/// reopened from the list.
fn active_local_file(workspace: &Workspace, cx: &App) -> Option<PathBuf> {
    let project = workspace.project().read(cx);
    if !project.is_local() {
        return None;
    }
    let project_path = workspace.active_item(cx)?.project_path(cx)?;
    project.absolute_path(&project_path, cx)
}

fn record_file(abs_path: PathBuf, cx: &App) {
    // A lossy copy of a path that is not UTF-8 would name a file that does not exist.
    let Some(abs_path) = abs_path.to_str().map(str::to_owned) else {
        return;
    };
    let files_db = RecentFilesDb::global(cx);
    db::write_and_log(
        cx,
        move || async move { files_db.record_file(abs_path).await },
    );
}

struct RecentFile {
    abs_path: PathBuf,
    display_path: SharedString,
    project_name: Option<SharedString>,
}

impl RecentFile {
    fn new(abs_path: PathBuf, project_roots: &[PathBuf]) -> Self {
        Self {
            display_path: abs_path.compact().to_string_lossy().into_owned().into(),
            project_name: project_name(&abs_path, project_roots),
            abs_path,
        }
    }
}

/// The name of the deepest root that holds the file. A root equal to the file
/// is a window opened on that file alone, which is not a project.
fn project_name(abs_path: &Path, project_roots: &[PathBuf]) -> Option<SharedString> {
    project_roots
        .iter()
        .filter(|root| root.as_path() != abs_path && abs_path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .and_then(|root| root.file_name())
        .map(|name| name.to_string_lossy().into_owned().into())
}

/// Splits a path into its file name and its folder, so that a long path cannot
/// push the name out of the row. Match positions follow the part they fall in.
fn path_labels(path: &str, positions: &[usize]) -> (HighlightedLabel, HighlightedLabel) {
    let name_start = path
        .rfind(std::path::is_separator)
        .map_or(0, |separator| separator + 1);
    let (directory, file_name) = path.split_at(name_start);
    let (directory_positions, name_positions): (Vec<usize>, Vec<usize>) =
        positions.iter().partition(|&&index| index < name_start);
    (
        HighlightedLabel::new(
            file_name.to_string(),
            name_positions
                .into_iter()
                .map(|index| index - name_start)
                .collect(),
        ),
        HighlightedLabel::new(directory.to_string(), directory_positions),
    )
}

async fn load_recent_files(
    files_db: RecentFilesDb,
    workspace_db: WorkspaceDb,
    fs: Arc<dyn Fs>,
    mut project_roots: Vec<PathBuf>,
) -> Vec<RecentFile> {
    let paths = files_db.recent_files().log_err().unwrap_or_default();
    if let Some(workspaces) = workspace_db
        .recent_project_workspaces(fs.as_ref())
        .await
        .log_err()
    {
        project_roots.extend(
            workspaces
                .into_iter()
                .filter(|recent| matches!(recent.location, SerializedWorkspaceLocation::Local))
                .flat_map(|recent| recent.paths.paths().to_vec()),
        );
    }

    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let abs_path = PathBuf::from(path);
        // A missing file is hidden rather than forgotten: it may be on a drive
        // that is not mounted, or on another git branch.
        if fs.is_file(&abs_path).await {
            files.push(RecentFile::new(abs_path, &project_roots));
        }
    }
    files
}

struct RecentFiles {
    picker: Entity<Picker<RecentFilesDelegate>>,
}

impl RecentFiles {
    fn toggle(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        let weak_workspace = cx.entity().downgrade();
        let fs = workspace.app_state().fs.clone();
        let active_file = active_local_file(workspace, cx);
        let open_roots = workspace
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
            .collect::<Vec<_>>();
        let files_db = RecentFilesDb::global(cx);
        let workspace_db = WorkspaceDb::global(cx);

        workspace.toggle_modal(window, cx, move |window, cx| {
            let delegate = RecentFilesDelegate {
                recent_files: cx.entity().downgrade(),
                workspace: weak_workspace,
                active_file,
                files: None,
                matches: Vec::new(),
                selected_index: 0,
            };
            let picker = cx.new(|cx| Picker::uniform_list(delegate, window, cx));
            let load =
                cx.background_spawn(load_recent_files(files_db, workspace_db, fs, open_roots));
            cx.spawn_in(window, async move |this, cx| {
                let files = load.await;
                this.update_in(cx, |this, window, cx| {
                    this.picker.update(cx, |picker, cx| {
                        picker.delegate.files = Some(files);
                        picker.refresh(window, cx);
                    });
                })
            })
            .detach_and_log_err(cx);
            Self { picker }
        });
    }
}

impl Render for RecentFiles {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("RecentFiles")
            .w(rems(34.))
            .child(self.picker.clone())
    }
}

impl Focusable for RecentFiles {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl EventEmitter<DismissEvent> for RecentFiles {}
impl ModalView for RecentFiles {}

struct RecentFilesDelegate {
    recent_files: WeakEntity<RecentFiles>,
    workspace: WeakEntity<Workspace>,
    active_file: Option<PathBuf>,
    /// `None` until the list has loaded.
    files: Option<Vec<RecentFile>>,
    matches: Vec<StringMatch>,
    selected_index: usize,
}

impl RecentFilesDelegate {
    fn file_at(&self, index: usize) -> Option<&RecentFile> {
        let candidate_id = self.matches.get(index)?.candidate_id;
        self.files.as_ref()?.get(candidate_id)
    }
}

impl PickerDelegate for RecentFilesDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "recent files"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Search recent files…".into()
    }

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        match &self.files {
            None => None,
            Some(files) if files.is_empty() => Some("No recent files".into()),
            Some(_) => Some("No matches".into()),
        }
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        index: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = index;
    }

    fn update_matches(
        &mut self,
        query: String,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let files = self.files.as_deref().unwrap_or_default();
        let query = query.trim();
        self.selected_index = 0;
        if query.is_empty() {
            self.matches = files
                .iter()
                .enumerate()
                .map(|(index, file)| StringMatch {
                    candidate_id: index,
                    score: 0.,
                    positions: Vec::new(),
                    string: file.display_path.clone(),
                })
                .collect();
            // Start on the previous file, so that opening the list and
            // confirming switches back to it.
            if files.len() > 1
                && files.first().map(|file| &file.abs_path) == self.active_file.as_ref()
            {
                self.selected_index = 1;
            }
        } else {
            let candidates = files
                .iter()
                .enumerate()
                .map(|(index, file)| StringMatchCandidate::new(index, &file.display_path))
                .collect::<Vec<_>>();
            self.matches = match_strings(
                &candidates,
                query,
                StringMatchOptions {
                    max_results: MaxResults::limit::<100>(),
                    ..Default::default()
                },
            );
        }
        Task::ready(())
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(abs_path) = self
            .file_at(self.selected_index)
            .map(|file| file.abs_path.clone())
        else {
            return;
        };
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| {
                workspace
                    .open_abs_path(
                        abs_path,
                        OpenOptions {
                            // Keeps the file's folder out of the project panel.
                            visible: Some(OpenVisible::None),
                            ..Default::default()
                        },
                        window,
                        cx,
                    )
                    .detach_and_log_err(cx);
            });
        }
        self.dismissed(window, cx);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.recent_files
            .update(cx, |_, cx| cx.emit(DismissEvent))
            .log_err();
    }

    fn render_match(
        &self,
        index: usize,
        selected: bool,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let file = self.file_at(index)?;
        let (file_name, directory) =
            path_labels(&file.display_path, &self.matches.get(index)?.positions);
        Some(
            ListItem::new(index)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(file_name.flex_none())
                        .child(
                            directory
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate_start(),
                        ),
                )
                .end_slot(
                    Label::new(
                        file.project_name
                            .clone()
                            .unwrap_or_else(|| "No project".into()),
                    )
                    .size(LabelSize::Small)
                    .color(Color::Muted),
                ),
        )
    }
}
