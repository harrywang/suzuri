use db::{
    query,
    sqlez::{domain::Domain, thread_safe_connection::ThreadSafeConnection},
    sqlez_macros::sql,
};

/// The `DELETE` in `record_file` spells the same number.
#[cfg(test)]
pub(crate) const MAX_RECENT_FILES: usize = 200;

/// Zed's own `recent_navigation_history` is kept per workspace and has no order
/// across workspaces. This is a domain of its own because a migration appended
/// to `WorkspaceDb` would collide with Zed's next one.
pub(crate) struct RecentFilesDb(ThreadSafeConnection);

impl Domain for RecentFilesDb {
    const NAME: &str = "SuzuriRecentFilesDb";
    const MIGRATIONS: &[&str] = &[sql!(
        CREATE TABLE IF NOT EXISTS suzuri_recent_files(
            abs_path TEXT PRIMARY KEY NOT NULL,
            sequence INTEGER NOT NULL
        ) STRICT;
    )];
}

db::static_connection!(RecentFilesDb, []);

impl RecentFilesDb {
    // A sequence orders the files because timestamps tie within a second. The
    // parentheses around the sum are needed: `sql!` rebuilds the query from
    // tokens and would otherwise produce `1FROM`.
    query! {
        pub(crate) async fn record_file(abs_path: String) -> Result<()> {
            INSERT INTO suzuri_recent_files(abs_path, sequence)
            VALUES ((?), (SELECT (IFNULL(MAX(sequence), 0) + 1) FROM suzuri_recent_files))
            ON CONFLICT(abs_path) DO UPDATE SET sequence = excluded.sequence;
            DELETE FROM suzuri_recent_files
            WHERE abs_path NOT IN (
                SELECT abs_path FROM suzuri_recent_files ORDER BY sequence DESC LIMIT 200
            );
        }
    }

    query! {
        pub(crate) fn recent_files() -> Result<Vec<String>> {
            SELECT abs_path FROM suzuri_recent_files ORDER BY sequence DESC
        }
    }

    query! {
        pub(crate) async fn clear() -> Result<()> {
            DELETE FROM suzuri_recent_files
        }
    }
}
