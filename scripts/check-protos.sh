#!/usr/bin/env bash
# Fails when a vendored .proto differs from its source of truth in a sibling repository.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
status=0
check() { # vendored, source
  if [[ ! -f "$2" ]]; then
    echo "skip   $1 (source not present: $2)"
  elif diff -q "$root/$1" "$2" >/dev/null; then
    echo "ok     $1"
  else
    echo "DRIFT  $1 differs from $2"; status=1
  fi
}
check crates/helios-proto/proto/gravity/v1/catalog.proto "$root/../gravity/src/gravity/grpc_api/catalog.proto"
check crates/helios-proto/proto/singularity/v1/singularity.proto \
  "$root/../singularity/crates/singularity-grpc/proto/singularity/v1/singularity.proto"
exit $status
