#!/bin/sh
# Installs the latest pull-sync release, or the tag given as the first argument:
#   gh api repos/ItsukiYoshida/pull-sync/contents/install.sh -H 'Accept: application/vnd.github.raw' | sh
#   ... | sh -s -- v0.1.0
# PULL_SYNC_BIN_DIR overrides the destination, ~/.local/bin.
set -eu

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  *) echo "pull-sync: no build for $(uname -sm)" >&2; exit 1 ;;
esac

bin=${PULL_SYNC_BIN_DIR:-$HOME/.local/bin}
mkdir -p "$bin"
# Inside $bin, so that mv replaces the binary atomically and running mirrors keep the old one.
tmp=$(mktemp -d "$bin/.pull-sync.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

gh release download ${1:+"$1"} --repo ItsukiYoshida/pull-sync --pattern "pull-sync-$target.tar.gz" --dir "$tmp"
tar -xzf "$tmp/pull-sync-$target.tar.gz" -C "$tmp"
"$tmp/pull-sync" --version
mv -f "$tmp/pull-sync" "$bin/pull-sync"
echo "installed: $bin/pull-sync"
