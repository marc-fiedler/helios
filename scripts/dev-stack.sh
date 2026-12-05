#!/usr/bin/env bash
# Run Helios against stand-ins instead of the real Gravity and Singularity, so the
# whole chat surface can be tried and smoke-tested offline. PostgreSQL is still real: set
# HELIOS_DATABASE_URL (or .env) accordingly.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -q -p helios-server
cargo build -q -p helios-core --features testing --example fake-services
./target/debug/examples/fake-services &
fakes=$!
trap 'kill $fakes 2>/dev/null' EXIT
HELIOS_GRAVITY_GRPC_URL=http://127.0.0.1:8498 HELIOS_SNAKENET_TOKEN=test-snakenet-token \
  HELIOS_SINGULARITY_GRPC_URL=http://127.0.0.1:8497 ./target/debug/helios serve
