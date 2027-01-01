#!/usr/bin/env bash
# Packs a release build into gantry-<version>-x86_64-linux.tar.gz plus a .sha256.
# Runs in a checkout of the release. The units come from this script's own
# checkout, since a release before 2.1.0 has none.
#
#   package_release.sh TAG [BINARY] [OUTDIR]
#
# The tarball is reproducible: sorted entries, fixed owner, the commit's time and
# no timestamp in gzip, so the same binary gives the same checksum.
set -euo pipefail

tag=${1:?a tag, as in v2.1.0}
binary=${2:-target/release/gantry}
outdir=${3:-dist}
packaging=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../packaging" && pwd)
name=gantry-${tag#v}-x86_64-linux

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -Dm755 "$binary" "$stage/$name/gantry"
install -Dm644 -t "$stage/$name/units" "$packaging/gantry.socket" "$packaging/gantry.service"
install -Dm644 -t "$stage/$name" README.md CHANGELOG.md LICENSE-APACHE LICENSE-MIT

mkdir -p "$outdir"
tar --sort=name --mtime="@$(git log -1 --format=%ct)" --owner=0 --group=0 --numeric-owner \
  -C "$stage" -cf - "$name" | gzip -9n > "$outdir/$name.tar.gz"
(cd "$outdir" && sha256sum "$name.tar.gz" | tee "$name.tar.gz.sha256")
