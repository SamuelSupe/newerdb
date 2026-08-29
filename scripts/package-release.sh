#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"

artifact_target=${1:?"usage: scripts/package-release.sh <target-triple> [release-binary-dir]"}
binary_dir=${2:-target/release}
release_version=$(awk '
  /^\[workspace.package\]$/ { in_package = 1; next }
  /^\[/ && in_package { exit }
  in_package && /^version = / {
    gsub(/^version = "/, "")
    gsub(/"$/, "")
    print
    exit
  }
' Cargo.toml)

if [[ -z "$release_version" ]]; then
  echo "package-release: workspace version not found" >&2
  exit 1
fi

for binary in newerdb newerdbd; do
  if [[ ! -x "$binary_dir/$binary" ]]; then
    echo "package-release: missing executable $binary_dir/$binary" >&2
    exit 1
  fi
done

package_name="newerdb-${release_version}-${artifact_target}"
stage_root=$(mktemp -d)
trap 'rm -rf "$stage_root"' EXIT
package_root="$stage_root/$package_name"

install -d "$package_root/bin" "$package_root/docs"
install -m 0755 "$binary_dir/newerdb" "$package_root/bin/newerdb"
install -m 0755 "$binary_dir/newerdbd" "$package_root/bin/newerdbd"
install -m 0644 README.md LICENSE "$package_root/"
install -m 0644 docs/architecture.md docs/operations.md "$package_root/docs/"
if [[ -f "docs/releases/v${release_version}.md" ]]; then
  install -d "$package_root/docs/releases"
  install -m 0644 "docs/releases/v${release_version}.md" "$package_root/docs/releases/"
fi
cp -R deploy "$package_root/deploy"

install -d dist
tar -C "$stage_root" -czf "dist/${package_name}.tar.gz" "$package_name"

(
  cd dist
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum ./"newerdb-${release_version}-"*.tar.gz | sed 's#  \./#  #' > SHA256SUMS.tmp
  else
    shasum -a 256 ./"newerdb-${release_version}-"*.tar.gz | sed 's#  \./#  #' > SHA256SUMS.tmp
  fi
  mv SHA256SUMS.tmp SHA256SUMS
)

echo "package-release: wrote dist/${package_name}.tar.gz and dist/SHA256SUMS"
