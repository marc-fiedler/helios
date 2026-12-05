#!/usr/bin/env bash
# Unit plus live tests. Needs PostgreSQL; set HELIOS_TEST_DATABASE_URL when it is not the default
# localhost:5432. Gravity / Singularity / provider tests also need their variables
# (docs/HOW_TO_TEST.md).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --workspace -- --include-ignored --test-threads=1 "$@"
