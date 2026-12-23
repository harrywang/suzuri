# Vendored `xattr` 0.2.3

This directory is a copy of the crates.io `xattr 0.2.3` package with one patch.
It exists only because `gpui 0.2.2` cannot build on Linux without it:

```
gpui 0.2.2 -> gpui_http_client 0.2.2 -> zed-async-tar 0.5.0-zed -> xattr 0.2.3
```

`xattr 0.2.3` maps `ENOATTR` to `libc::ENOATTR` on every Unix platform. `libc
0.2.191` no longer defines `ENOATTR` on Linux, so the crate fails to compile:

```
error[E0425]: cannot find value `ENOATTR` in crate `::libc`
```

`xattr 0.2.3` is the last `0.2.x` release, and `zed-async-tar` requires `0.2`, so
the fixed `xattr 1.x` cannot be substituted. The workspace therefore patches
`vendor/xattr/src/sys/mod.rs`:

```rust
#[cfg(any($(target_os = $platform),*))]
#[cfg(any(target_os = "linux", target_os = "android"))]
pub const ENOATTR: ::libc::c_int = ::libc::ENODATA;
#[cfg(any($(target_os = $platform),*))]
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub const ENOATTR: ::libc::c_int = ::libc::ENOATTR;
```

On Linux and Android `ENOATTR` is an alias of `ENODATA`; other platforms keep
`libc::ENOATTR`. Both constants keep the macro's outer
`#[cfg(any($(target_os = $platform),*))]` gate: the macro expands once per
platform group, so without it macOS and the BSDs would define `ENOATTR` twice
(`E0428`).

The crate is wired through the workspace root:

```toml
[patch.crates-io]
xattr = { path = "vendor/xattr" }
```

It is not a workspace member. Remove this directory and the patch when `gpui`
moves to `xattr 1.x` (or a fixed `0.2.x` release appears).

Licenses: `LICENSE-APACHE`, `LICENSE-MIT` (copied from the package).
