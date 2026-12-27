#!/usr/bin/env bash
set -euo pipefail

project_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$project_dir"

./scripts/prepare-assets.sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
node scripts/test-proxy-paths.cjs
cargo test --locked
cargo build --locked --release --target x86_64-unknown-linux-musl
install -m 0755 \
  target/x86_64-unknown-linux-musl/release/miniserve-qnap-manager \
  x86_64/bin/miniserve-qnap-manager
file x86_64/bin/miniserve-qnap-manager
manager_ldd="$(ldd x86_64/bin/miniserve-qnap-manager 2>&1 || true)"
if ! grep -Eq 'not a dynamic executable|statically linked' <<<"${manager_ldd}"; then
  echo "Manager binary is not statically linked:" >&2
  echo "${manager_ldd}" >&2
  exit 1
fi

sh -n shared/miniserve-qnap.sh package_routines data-package-adaptor.sh
bash -n scripts/*.sh
if grep -nE '^[[:space:]]*nohup[[:space:]]' shared/*.sh scripts/*.sh; then
  echo "QTS does not guarantee that nohup is installed" >&2
  exit 1
fi

./scripts/smoke-test.sh x86_64/bin/miniserve-qnap-manager x86_64/bin/miniserve

package_version="$(sed -n 's/^QPKG_VER="\([^"]*\)"/\1/p' qpkg.cfg)"
[[ -n "$package_version" ]] || { echo "QPKG version not found" >&2; exit 1; }
fakeroot qbuild --build-arch x86_64 --strict
package="build/miniserve-qnap_${package_version}_x86_64.qpkg"
[[ -f "$package" ]] || { echo "QPKG output not found: $package" >&2; exit 1; }
(
  cd build
  md5sum "$(basename "$package")" >"$(basename "$package").md5"
  md5sum -c "$(basename "$package").md5"
  sha256sum "$(basename "$package")"
)
./scripts/verify-qpkg.sh "$package"
