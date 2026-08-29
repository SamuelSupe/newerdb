#!/usr/bin/env bash
set -euo pipefail

# This is a bounded, repeatable local release gate. The v0.2 contract excludes
# the 1 TiB case and keeps long-running OLTP/recovery evidence in separate gates.

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"

run() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
  "$@"
}

run cargo fmt --all -- --check
run cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
run cargo test --locked --workspace --all-targets --all-features
run cargo build --locked --release -p newerdbd -p newerdb
run scripts/acceptance/minio-saturation-smoke.sh --syntax-only
run scripts/acceptance/kubernetes-restart.sh --syntax-only
run scripts/acceptance/container-functional-smoke.sh --syntax-only

if command -v kubectl >/dev/null 2>&1; then
  run kubectl apply --dry-run=client -k deploy
fi

if [[ "${SKIP_DOCKER_BUILD:-0}" != "1" ]]; then
  command -v docker >/dev/null || {
    echo "release-gate: docker is required for the container gate (set SKIP_DOCKER_BUILD=1 to omit it)" >&2
    exit 2
  }
  image_tag=${NEWERDB_RELEASE_GATE_IMAGE:-newerdb:release-gate}
  docker_build=(docker build --pull=false --tag "$image_tag")
  cargo_ca=${NEWERDB_CARGO_CA_FILE:-/etc/ssl/cert.pem}
  if [[ -r "$cargo_ca" ]]; then
    docker_build+=(--secret "id=cargo-ca,src=$cargo_ca")
  fi
  docker_build+=(.)
  run "${docker_build[@]}"
  user=$(docker inspect --format='{{.Config.User}}' "$image_tag")
  [[ "$user" == "10001:10001" ]] || {
    echo "release-gate: image must run as UID/GID 10001, got $user" >&2
    exit 1
  }
fi

echo "release-gate: PASS (bounded local checks only; formal OLTP and Kubernetes recovery run separately; 1 TiB excluded)"
