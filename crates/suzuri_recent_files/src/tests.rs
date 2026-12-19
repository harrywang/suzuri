use std::{path::PathBuf, sync::Arc};

use fs::Fs as _;
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use workspace::{AppState, MultiWorkspace, OpenOptions, OpenVisible, Workspace, open_paths};

use super::{
    ClearRecentFiles, OpenRecentFile, RecentFiles, active_local_file, path_labels,
    persistence::{MAX_RECENT_FILES, RecentFilesDb},
    project_name,
};

#[gpui::test]
async fn test_history_is_bounded_and_most_recent_first() {
    let db = RecentFilesDb::open_test_db("test_history_is_bounded_and_most_recent_first").await;
    for path in ["/a", "/b", "/a"] {
        db.record_file(path.to_string()).await.unwrap();
    }
    assert_eq!(db.recent_files().unwrap(), ["/a", "/b"]);

    for index in 0..MAX_RECENT_FILES {
        // Returning to one file must not push the others out.
        db.record_file("/a".to_string()).await.unwrap();
        assert!(db.recent_files().unwrap().len() >= 2);
        db.record_file(format!("/file-{index}")).await.unwrap();
    }
    let paths = db.recent_files().unwrap();
    assert_eq!(paths.len(), MAX_RECENT_FILES);
    assert_eq!(paths[0], format!("/file-{}", MAX_RECENT_FILES - 1));
    assert!(!paths.contains(&"/b".to_string()));
}

#[test]
fn test_project_name_is_the_deepest_root() {
    let roots = ["/work", "/work/app", "/notes/todo.md"].map(PathBuf::from);
    let name = |path: &str| project_name(&PathBuf::from(path), &roots);
    assert_eq!(name("/work/app/src/main.rs").as_deref(), Some("app"));
    assert_eq!(name("/work/readme.md").as_deref(), Some("work"));
    assert_eq!(name("/notes/todo.md"), None);
    assert_eq!(name("/tmp/scratch.md"), None);
}

#[test]
fn test_match_positions_follow_the_name_and_the_folder() {
    let (name, folder) = path_labels("~/笔记/draft.md", &[2, 5, 9, 11]);
    assert_eq!(
        (name.text(), name.highlight_indices()),
        ("draft.md", &[0, 2][..])
    );
    assert_eq!(
        (folder.text(), folder.highlight_indices()),
        ("~/笔记/", &[2, 5][..])
    );

    let (name, folder) = path_labels("draft.md", &[0]);
    assert_eq!(
        (name.text(), name.highlight_indices()),
        ("draft.md", &[0][..])
    );
    assert_eq!(folder.text(), "");
}

async fn open_project(
    cx: &mut TestAppContext,
) -> (Arc<AppState>, Entity<Workspace>, VisualTestContext) {
    let app_state = cx.update(|cx| {
        let app_state = AppState::test(cx);
        cx.set_global(db::AppDatabase::test_new());
        editor::init(cx);
        super::init(cx);
        app_state
    });
    let fs = app_state.fs.as_fake();
    fs.insert_tree("/project", json!({ "draft.md": "", "refs.bib": "" }))
        .await;
    fs.insert_tree("/notes", json!({ "todo.md": "" })).await;
    cx.update(|cx| {
        open_paths(
            &[PathBuf::from("/project")],
            app_state.clone(),
            OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();
    cx.run_until_parked();
    let window = cx.update(|cx| cx.windows()[0].downcast::<MultiWorkspace>().unwrap());
    let workspace = window
        .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
        .unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx);
    (app_state, workspace, cx)
}

async fn open_file(workspace: &Entity<Workspace>, path: &str, cx: &mut VisualTestContext) {
    workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_abs_path(
                PathBuf::from(path),
                OpenOptions {
                    visible: Some(OpenVisible::None),
                    ..Default::default()
                },
                window,
                cx,
            )
        })
        .await
        .unwrap();
    cx.run_until_parked();
}

fn recorded(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| RecentFilesDb::global(cx).recent_files().unwrap())
}

/// The listed files with their projects, and the selected index.
fn listed(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> (Vec<(String, Option<String>)>, usize) {
    workspace.read_with(cx, |workspace, cx| {
        let modal = workspace.active_modal::<RecentFiles>(cx).unwrap();
        let delegate = &modal.read(cx).picker.read(cx).delegate;
        let files = (0..delegate.matches.len())
            .filter_map(|index| delegate.file_at(index))
            .map(|file| {
                (
                    file.display_path.to_string(),
                    file.project_name.as_ref().map(|name| name.to_string()),
                )
            })
            .collect();
        (files, delegate.selected_index)
    })
}

#[gpui::test]
async fn test_open_recent_file(cx: &mut TestAppContext) {
    let (app_state, workspace, mut cx) = open_project(cx).await;
    let cx = &mut cx;
    open_file(&workspace, "/project/draft.md", cx).await;
    open_file(&workspace, "/project/refs.bib", cx).await;
    open_file(&workspace, "/notes/todo.md", cx).await;
    open_file(&workspace, "/project/draft.md", cx).await;
    let all = ["/project/draft.md", "/notes/todo.md", "/project/refs.bib"];
    assert_eq!(recorded(cx), all);

    let fs = app_state.fs.as_fake();
    fs.remove_file("/project/refs.bib".as_ref(), Default::default())
        .await
        .unwrap();
    cx.run_until_parked();

    cx.dispatch_action(OpenRecentFile);
    cx.run_until_parked();
    let draft = ("/project/draft.md".to_string(), Some("project".to_string()));
    let todo = ("/notes/todo.md".to_string(), None);
    assert_eq!(
        listed(&workspace, cx),
        (vec![draft, todo.clone()], 1),
        "the missing file is hidden and the previous file is selected"
    );
    assert_eq!(recorded(cx), all, "the missing file is not forgotten");

    cx.simulate_input("todo");
    cx.run_until_parked();
    assert_eq!(listed(&workspace, cx), (vec![todo], 0));

    cx.dispatch_action(menu::Confirm);
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert!(workspace.active_modal::<RecentFiles>(cx).is_none());
        assert_eq!(
            active_local_file(workspace, cx),
            Some(PathBuf::from("/notes/todo.md"))
        );
        assert_eq!(workspace.visible_worktrees(cx).count(), 1);
    });
    assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);

    cx.dispatch_action(ClearRecentFiles);
    cx.run_until_parked();
    assert!(recorded(cx).is_empty());
}
