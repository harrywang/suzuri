//! The settings window's Suzuri page. It holds the fork's own settings in a
//! file Zed never edits, so `page_data.rs` carries one line for it instead of
//! sections woven into Zed's pages.

use std::num::NonZeroU32;

use crate::{SettingField, SettingItem, SettingsPage, SettingsPageItem, USER};

pub(crate) fn suzuri_page() -> SettingsPage {
    SettingsPage {
        title: "Suzuri",
        items: auto_sync_section()
            .into_iter()
            .chain(pdf_viewer_section())
            .collect(),
    }
}

fn pdf_viewer_section() -> [SettingsPageItem; 2] {
    [
        SettingsPageItem::SectionHeader("PDF Viewer"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Dark Pages",
            description: "Recolor PDF pages to match the theme while a dark theme is active.",
            field: Box::new(SettingField::<bool> {
                organization_override: None,
                json_path: Some("pdf_viewer.dark_pages"),
                pick: |content| content.pdf_viewer.as_ref()?.dark_pages.as_ref(),
                write: |content, value, _| {
                    content.pdf_viewer.get_or_insert_default().dark_pages = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

fn auto_sync_section() -> [SettingsPageItem; 3] {
    [
        SettingsPageItem::SectionHeader("Auto Sync"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Sync Delay",
            description: "Seconds to wait after your last edit before syncing.",
            field: Box::new(SettingField::<NonZeroU32> {
                organization_override: None,
                json_path: Some("auto_sync.sync_delay_seconds"),
                pick: |content| content.auto_sync.as_ref()?.sync_delay_seconds.as_ref(),
                write: |content, value, _| {
                    content.auto_sync.get_or_insert_default().sync_delay_seconds = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Pull Interval",
            description: "Minutes between checks for changes from your other computers.",
            field: Box::new(SettingField::<NonZeroU32> {
                organization_override: None,
                json_path: Some("auto_sync.pull_interval_minutes"),
                pick: |content| content.auto_sync.as_ref()?.pull_interval_minutes.as_ref(),
                write: |content, value, _| {
                    content
                        .auto_sync
                        .get_or_insert_default()
                        .pull_interval_minutes = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
