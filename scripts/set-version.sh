#!/bin/sh
# Sets the workspace version that every crate, package and the browser build report: release.yml runs
# it before each platform's build, so all platforms carry the same version.
set -eu
perl -pi -e 's/^version = ".*"/version = "'"$1"'"/' Cargo.toml
grep -q "^version = \"$1\"\$" Cargo.toml
