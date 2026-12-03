//! Asks what to do when a file with unsaved edits changes on disk.
//!
//! Autosave refuses to write over such a file, but it does so silently: the edits
//! stop being saved, and nothing says that an agent rewrote the file underneath
//! them. This shows one notification per conflict, which unlike a dialog cannot
//! take a keystroke meant for the text being typed.

use collections::HashSet;
use gpui::{App, AppContext as _, Context, DismissEvent, Entity, SharedString, WeakEntity, Window};
use project::ProjectPath;
use std::{cell::RefCell, rc::Rc};
use util::ResultExt as _;
use workspace::{
    ItemHandle, Pane, Toast, WeakItemHandle, Workspace,
    item::{ItemBufferKind, SaveOptions},
    notifications::{NotificationId, simple_message_notification::MessageNotification},
    pane::Event as PaneEvent,
};

/// The files already asked about, so that a dismissed notification stays dismissed
/// until its conflict is resolved.
type AskedAbout = Rc<RefCell<HashSet<ProjectPath>>>;

pub fn init(cx: &mut App) {
    cx.observe_new(
        |workspace: &mut Workspace, window: Option<&mut Window>, cx: &mut Context<Workspace>| {
            let Some(window) = window else {
                return;
            };
            let asked_about = AskedAbout::default();
            for pane in workspace.panes().to_vec() {
                watch_pane(&pane, asked_about.clone(), window, cx);
            }
            cx.subscribe_in(&cx.entity(), window, move |_, _, event, window, cx| {
                if let workspace::Event::PaneAdded(pane) = event {
                    watch_pane(pane, asked_about.clone(), window, cx);
                }
            })
            .detach();
        },
    )
    .detach();
}

fn watch_pane(
    pane: &Entity<Pane>,
    asked_about: AskedAbout,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    cx.subscribe_in(pane, window, move |workspace, _, event, _, cx| {
        // `ChangeItemTitle` is sent whenever an item's dirty or conflict state may
        // have changed.
        if matches!(
            event,
            PaneEvent::ChangeItemTitle | PaneEvent::RemovedItem { .. }
        ) {
            update_notifications(workspace, &asked_about, cx);
        }
    })
    .detach();
}

fn notification_id(path: &ProjectPath) -> NotificationId {
    struct ChangedOnDisk;

    NotificationId::composite::<ChangedOnDisk>(SharedString::from(format!(
        "{}:{}",
        path.worktree_id,
        path.path.as_unix_str()
    )))
}

fn update_notifications(
    workspace: &mut Workspace,
    asked_about: &AskedAbout,
    cx: &mut Context<Workspace>,
) {
    let conflicts = workspace
        .panes()
        .iter()
        .flat_map(|pane| pane.read(cx).items())
        .filter(|item| {
            item.buffer_kind(cx) == ItemBufferKind::Singleton
                && item.is_dirty(cx)
                && item.has_conflict(cx)
                && item.can_save(cx)
                && !item.has_deleted_file(cx)
        })
        .filter_map(|item| Some((item.project_path(cx)?, item.boxed_clone())))
        .collect::<Vec<_>>();

    let mut asked_about = asked_about.borrow_mut();
    asked_about.retain(|path| {
        let in_conflict = conflicts.iter().any(|(other, _)| other == path);
        if !in_conflict {
            workspace.dismiss_notification(&notification_id(path), cx);
        }
        in_conflict
    });
    for (path, item) in conflicts {
        if asked_about.insert(path.clone()) {
            notify(workspace, &path, item.as_ref(), cx);
        }
    }
}

#[derive(Clone, Copy)]
enum Resolution {
    Reload,
    Overwrite,
}

fn notify(
    workspace: &mut Workspace,
    path: &ProjectPath,
    item: &dyn ItemHandle,
    cx: &mut Context<Workspace>,
) {
    let name = item.tab_content_text(0, cx);
    let weak_workspace = cx.weak_entity();
    let item: Rc<dyn WeakItemHandle> = Rc::from(item.downgrade_item());
    let resolve = move |resolution| {
        let workspace = weak_workspace.clone();
        let item = item.clone();
        move |window: &mut Window, cx: &mut Context<MessageNotification>| {
            resolve_conflict(resolution, item.as_ref(), workspace.clone(), window, cx);
            cx.emit(DismissEvent);
        }
    };
    workspace.show_notification(notification_id(path), cx, |cx| {
        cx.new(|cx| {
            MessageNotification::new(
                "Saving is paused so that your unsaved edits do not overwrite the new version.",
                cx,
            )
            .with_title(format!("{name} changed on disk"))
            .primary_message("Reload from Disk")
            .primary_on_click(resolve(Resolution::Reload))
            .secondary_message("Overwrite with My Version")
            .secondary_on_click(resolve(Resolution::Overwrite))
            .show_suppress_button(false)
        })
    });
}

fn resolve_conflict(
    resolution: Resolution,
    item: &dyn WeakItemHandle,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((item, project)) = item.upgrade().zip(
        workspace
            .read_with(cx, |workspace, _| workspace.project().clone())
            .log_err(),
    ) else {
        return;
    };
    let name = item.tab_content_text(0, cx);
    let task = match resolution {
        Resolution::Reload => item.reload(project, window, cx),
        Resolution::Overwrite => item.save(
            SaveOptions {
                format: false,
                force_format: false,
                autosave: false,
            },
            project,
            window,
            cx,
        ),
    };
    cx.spawn(async move |cx| {
        let succeeded = task.await.log_err().is_some() && !cx.update(|cx| item.has_conflict(cx));
        if !succeeded {
            struct ResolutionFailed;

            let message = match resolution {
                Resolution::Reload => format!("Could not reload {name} from disk"),
                Resolution::Overwrite => format!("Could not save {name}"),
            };
            workspace
                .update(cx, |workspace, cx| {
                    workspace.show_toast(
                        Toast::new(NotificationId::unique::<ResolutionFailed>(), message),
                        cx,
                    )
                })
                .log_err();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::Editor;
    use gpui::{TestAppContext, UpdateGlobal as _, VisualTestContext};
    use project::{FakeFs, Fs as _, Project};
    use serde_json::json;
    use settings::{AutosaveSetting, SettingsStore};
    use std::{path::Path, sync::Arc, time::Duration};
    use util::{path, rel_path::rel_path};
    use workspace::MultiWorkspace;

    const AUTOSAVE_DELAY: Duration = Duration::from_millis(1000);

    async fn open_note(
        cx: &mut TestAppContext,
    ) -> (
        Arc<FakeFs>,
        Entity<Workspace>,
        Entity<Editor>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            init(cx);
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |settings| {
                    settings.workspace.autosave = Some(AutosaveSetting::AfterDelay {
                        milliseconds: settings::DelayMs(1000),
                    });
                })
            });
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/notes"), json!({ "note.md": "original" }))
            .await;
        let project = Project::test(fs.clone(), [path!("/notes").as_ref()], cx).await;
        let worktree_id = project.read_with(cx, |project, cx| {
            project.worktrees(cx).next().unwrap().read(cx).id()
        });
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let editor = workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_path((worktree_id, rel_path("note.md")), None, true, window, cx)
            })
            .await
            .unwrap()
            .downcast::<Editor>()
            .unwrap();
        cx.run_until_parked();
        (fs, workspace, editor, cx)
    }

    fn type_text(editor: &Entity<Editor>, cx: &mut VisualTestContext) {
        editor.update_in(cx, |editor, window, cx| {
            editor.insert("typed ", window, cx);
        });
    }

    async fn write_as_agent(fs: &FakeFs, text: &str) {
        fs.write(Path::new(path!("/notes/note.md")), text.as_bytes())
            .await
            .unwrap();
    }

    async fn text_on_disk(fs: &FakeFs) -> String {
        fs.load(Path::new(path!("/notes/note.md"))).await.unwrap()
    }

    fn notification_count(workspace: &Entity<Workspace>, cx: &VisualTestContext) -> usize {
        workspace.read_with(cx, |workspace, _| workspace.notification_ids().len())
    }

    fn resolve(
        resolution: Resolution,
        workspace: &Entity<Workspace>,
        editor: &Entity<Editor>,
        cx: &mut VisualTestContext,
    ) {
        let item = ItemHandle::downgrade_item(editor);
        let workspace = workspace.downgrade();
        cx.update(|window, cx| {
            resolve_conflict(resolution, item.as_ref(), workspace, window, cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_autosave_still_saves_without_a_conflict(cx: &mut TestAppContext) {
        let (fs, workspace, editor, cx) = open_note(cx).await;
        type_text(&editor, cx);
        cx.executor().advance_clock(AUTOSAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(text_on_disk(&fs).await, "typed original");
        assert_eq!(notification_count(&workspace, cx), 0);
    }

    #[gpui::test]
    async fn test_conflict_asks_once_and_reloads(cx: &mut TestAppContext) {
        let (fs, workspace, editor, cx) = open_note(cx).await;
        type_text(&editor, cx);
        write_as_agent(&fs, "from the agent").await;
        cx.run_until_parked();
        assert_eq!(notification_count(&workspace, cx), 1);

        cx.executor().advance_clock(AUTOSAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(text_on_disk(&fs).await, "from the agent");

        let ids = workspace.read_with(cx, |workspace, _| workspace.notification_ids());
        workspace.update(cx, |workspace, cx| {
            workspace.dismiss_notification(&ids[0], cx)
        });
        write_as_agent(&fs, "from the agent again").await;
        type_text(&editor, cx);
        cx.run_until_parked();
        assert_eq!(notification_count(&workspace, cx), 0);

        resolve(Resolution::Reload, &workspace, &editor, cx);
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "from the agent again"
        );
        assert_eq!(notification_count(&workspace, cx), 0);
    }

    #[gpui::test]
    async fn test_overwriting_resolves_the_conflict(cx: &mut TestAppContext) {
        let (fs, workspace, editor, cx) = open_note(cx).await;
        type_text(&editor, cx);
        write_as_agent(&fs, "from the agent").await;
        cx.run_until_parked();
        assert_eq!(notification_count(&workspace, cx), 1);

        resolve(Resolution::Overwrite, &workspace, &editor, cx);
        assert_eq!(text_on_disk(&fs).await, "typed original");
        assert_eq!(notification_count(&workspace, cx), 0);
    }

    /// The file system reports a change some time after it happened, and autosave
    /// may come due in between.
    #[gpui::test]
    async fn test_autosave_notices_a_change_not_yet_reported(cx: &mut TestAppContext) {
        let (fs, workspace, editor, cx) = open_note(cx).await;
        fs.pause_events();
        type_text(&editor, cx);
        write_as_agent(&fs, "from the agent").await;
        cx.executor().advance_clock(AUTOSAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(text_on_disk(&fs).await, "from the agent");
        assert_eq!(notification_count(&workspace, cx), 1);
    }
}
