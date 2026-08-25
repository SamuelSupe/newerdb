#!/usr/bin/env bash
set -euo pipefail

# This is a bounded, repeatable local release gate. It deliberately does not
# run the 1 TiB recovery test or any long-duration soak.

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"

run() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
  "$@"
}

run cargo fmt --all -- --check
run cargo clippy --workspace --all-targets --all-features -- -D warnings
run cargo test --workspace --all-targets --all-features
run cargo build --locked --release -p newerdbd -p newerdb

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

echo "release-gate: PASS (bounded local checks only; 1 TiB and long-soak gates not run)"
