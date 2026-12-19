#!/bin/sh
# cargo in src-tauri with a shared box's defaults, for package.json's scripts (the admin's Run buttons):
# rustup's cargo even when PATH lacks it (the admin's runs get the service's PATH), the output outside the project
# (the admin's scan walks the folder), and 4 jobs. Each can be set from outside.
set -e
cd "$(dirname "$0")/../src-tauri"
PATH="$HOME/.cargo/bin:$PATH"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/spiridush-desktop-target}"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
export PATH CARGO_TARGET_DIR CARGO_BUILD_JOBS
exec cargo "$@"
