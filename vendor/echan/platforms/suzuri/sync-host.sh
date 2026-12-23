#!/usr/bin/env bash
#
# Vendor the echan sources a Suzuri working copy compiles.
#
# The working copy used to reach across to `../echan` by path. This script copies
# the crates that build `echan-suzuri` and `echarts_gpui_probe` into
# `<working-copy>/vendor/echan/` and repoints the working copy at that copy, so no
# build step reads the neighbouring checkout.
#
#   ./platforms/suzuri/sync-host.sh [WORKING_COPY]
#   SUZURI_WORK=/path/to/suzuri-work ./platforms/suzuri/sync-host.sh
#
# The working copy defaults to `../suzuri-work` next to this repository. The
# vendored tree is generated: the script replaces it on every run. Keep it tracked
# in the working copy; do not add it to `.gitignore`. Re-run the script after
# changing echan.

set -euo pipefail

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
echan_root="$(cd "$here/../.." && pwd)"

dest="${1:-${SUZURI_WORK:-$echan_root/../suzuri-work}}"
[[ -d "$dest" ]] || die "working copy not found: $dest (pass it as the first argument or set SUZURI_WORK)"
dest="$(cd "$dest" && pwd)"
[[ -f "$dest/Cargo.toml" ]] || die "not a Cargo workspace: $dest"
[[ "$dest" != "$echan_root" ]] || die "the working copy must be a different directory from echan"

vendor="$dest/vendor/echan"
printf 'echan        %s\n' "$echan_root"
printf 'working copy %s\n' "$dest"
printf 'vendor       %s\n' "$vendor"

rm -rf "$vendor"
mkdir -p "$vendor/crates" "$vendor/platforms" "$vendor/vendor"
cp -a "$echan_root/Cargo.toml" "$vendor/Cargo.toml"
# Keep the MIT license notice alongside the vendored sources.
cp -a "$echan_root/LICENSE-MIT" "$vendor/LICENSE-MIT"
cp -a "$echan_root/crates/." "$vendor/crates/"
cp -a "$echan_root/platforms/suzuri" "$vendor/platforms/suzuri"
# `include_bytes!` pulls the deterministic fonts from `assets/fonts`.
cp -a "$echan_root/assets" "$vendor/assets"
# The echan workspace patches `xattr` by path; keep the patch target resolvable.
cp -a "$echan_root/vendor/xattr" "$vendor/vendor/xattr"

root_manifest="$dest/Cargo.toml"
probe_manifest="$dest/crates/echarts_gpui_probe/Cargo.toml"

# Suzuri now pins GPUI as a git dependency. Point the vendored echan workspace
# at the same source so `echan-gpu` and the host resolve one `gpui` package and
# share its types. Hosts that still patch GPUI to a path crate keep echan's
# crates.io pin and let `[patch.crates-io]` redirect it instead.
host_gpui="$(sed -n 's/^gpui = //p' "$root_manifest" | head -n 1)"
if [[ "$host_gpui" == *"git ="* ]]; then
    sed -i "s|^gpui = \"=0\\.2\\.2\"$|gpui = $host_gpui|" "$vendor/Cargo.toml"
    grep -qF "gpui = $host_gpui" "$vendor/Cargo.toml" \
        || die "could not point the vendored echan workspace at the host's git gpui"
fi

# The adapter is a workspace dependency of the host.
sed -i 's|"\.\./echan/platforms/suzuri"|"vendor/echan/platforms/suzuri"|' "$root_manifest"
grep -qF '"vendor/echan/platforms/suzuri"' "$root_manifest" \
    || die "could not repoint echan-suzuri in $root_manifest"

# The GPUI probe depends on three echan crates directly.
if [[ -f "$probe_manifest" ]]; then
    sed -i 's|"\.\./\.\./\.\./echan/|"../../vendor/echan/|g' "$probe_manifest"
    if grep -qF '"../../../echan/' "$probe_manifest"; then
        die "could not repoint every echan crate in $probe_manifest"
    fi
fi

# `vendor/echan` is a path dependency inside the host workspace directory, which
# Cargo would treat as a workspace member. It has its own workspace root, so
# exclude it from member discovery.
if ! grep -qF '"vendor/echan"' "$root_manifest"; then
    if grep -q '^exclude' "$root_manifest"; then
        sed -i '0,/^exclude[[:space:]]*=[[:space:]]*\[/s||exclude = ["vendor/echan", |' "$root_manifest"
    else
        sed -i '0,/^\[workspace\]$/{s||[workspace]\nexclude = ["vendor\/echan"]|}' "$root_manifest"
    fi
    grep -qF '"vendor/echan"' "$root_manifest" \
        || die "could not add vendor/echan to the workspace exclude list"
fi

printf '\nok: the working copy now builds echan-suzuri from vendor/echan\n'
printf '    next: cd %s && cargo check -p echan-suzuri\n' "$dest"
