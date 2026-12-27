#!/usr/bin/env bash
set -euo pipefail

MINISERVE_VERSION="0.35.0"
MINISERVE_SHA256="c630ee030d5d9d83c88c5cc72f43ae215b0c214d64fd7afc92244fe369af2964"

project_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work_dir="$(mktemp -d /tmp/miniserve-qnap-assets.XXXXXX)"
cleanup() {
  find "$work_dir" -depth -delete 2>/dev/null || true
}
trap cleanup EXIT

asset="miniserve-${MINISERVE_VERSION}-x86_64-unknown-linux-musl"
url="https://github.com/svenstaro/miniserve/releases/download/v${MINISERVE_VERSION}/${asset}"

curl -fL --retry 3 -o "$work_dir/miniserve" "$url"
echo "${MINISERVE_SHA256}  $work_dir/miniserve" | sha256sum -c -

mkdir -p "$project_dir/x86_64/bin"
install -m 0755 "$work_dir/miniserve" "$project_dir/x86_64/bin/miniserve"

file "$project_dir/x86_64/bin/miniserve"
ldd_output="$(ldd "$project_dir/x86_64/bin/miniserve" 2>&1 || true)"
if ! grep -Eq 'not a dynamic executable|statically linked' <<<"$ldd_output"; then
  echo "Downloaded miniserve binary is not statically linked:" >&2
  echo "$ldd_output" >&2
  exit 1
fi
"$project_dir/x86_64/bin/miniserve" --version
