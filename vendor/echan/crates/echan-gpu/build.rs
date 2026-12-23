// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Linux link shim for GPUI's X11 backend.
//!
//! `gpui 0.2.2` links `-lxkbcommon-x11`, which needs the unversioned
//! `libxkbcommon-x11.so` symlink shipped by `libxkbcommon-x11-dev`. Some Linux
//! hosts only install the runtime package (`libxkbcommon-x11.so.0`), so the
//! final link fails even though the library is present. When the unversioned
//! symlink is missing, create one in `OUT_DIR` and add that directory to the
//! link search path.
//!
//! This is a host workaround, not a renderer dependency: it is a no-op on
//! non-Linux targets and on hosts that have the development package installed.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }

    const DIRS: &[&str] = &[
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/lib/x86_64-linux-gnu",
        "/lib/aarch64-linux-gnu",
    ];

    if DIRS
        .iter()
        .any(|dir| Path::new(dir).join("libxkbcommon-x11.so").exists())
    {
        return;
    }

    let Some(versioned) = DIRS
        .iter()
        .map(|dir| Path::new(dir).join("libxkbcommon-x11.so.0"))
        .find(|path| path.exists())
    else {
        // Nothing to link against; let the linker report the real error.
        return;
    };

    let link_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("link");
    if fs::create_dir_all(&link_dir).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        let link = link_dir.join("libxkbcommon-x11.so");
        if !link.exists() && std::os::unix::fs::symlink(&versioned, &link).is_err() {
            return;
        }
    }
    println!("cargo:rustc-link-search=native={}", link_dir.display());
}
