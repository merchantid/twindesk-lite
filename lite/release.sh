#!/bin/sh
# TwinDesk Lite. GPL-3.0.
# Publishes a release, which is what src/update.rs looks for: a `lite-v<version>` tag, this system's
# file, and the SHA256SUMS the update is checked against.
#
#   ./release.sh                 the Mac app, from this computer
#   ./release.sh --notes "…"     with release notes of your own
#
# The Windows exe comes out of the Build Lite workflow (.github/workflows/build-lite.yml). Put it in
# out/release/ before running this and it goes up with the rest; otherwise Windows keeps the version
# of the previous release until the next run.
set -eu
cd "$(dirname "$0")"

V=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
[ -n "$V" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
TAG="lite-v$V"
OUT=out/release
NOTES="TwinDesk Lite $V"
[ "${1:-}" = "--notes" ] && { NOTES=$2; shift 2; }

command -v gh >/dev/null || { echo "gh is needed to publish; see cli.github.com" >&2; exit 1; }
if [ -n "$(git -C .. status --porcelain -- lite)" ] && [ -z "${ALLOW_DIRTY:-}" ]; then
  echo "lite/ has changes that aren't committed: a release nobody can rebuild." >&2
  echo "Commit them, or run again with ALLOW_DIRTY=1." >&2
  exit 1
fi
if gh release view "$TAG" >/dev/null 2>&1; then
  echo "$TAG is already released; raise the version in Cargo.toml first." >&2
  exit 1
fi

cargo test
./build-mac.sh universal

mkdir -p "$OUT"
rm -f "$OUT"/*.zip "$OUT"/SHA256SUMS
ditto -c -k --keepParent "out/TwinDesk Lite.app" "$OUT/TwinDeskLite-$V-universal.zip"
# The workflow's exe arrives without a version in its name; update.rs asks for one.
[ -f "$OUT/TwinDeskLite-Setup.exe" ] && mv "$OUT/TwinDeskLite-Setup.exe" "$OUT/TwinDeskLite-$V-Setup.exe"
( cd "$OUT" && shasum -a 256 TwinDeskLite-* > SHA256SUMS )

echo
ls -l "$OUT"
cat "$OUT/SHA256SUMS"
echo
printf 'Publish %s? [y/N] ' "$TAG"
read -r ok
case "$ok" in [yY]*) ;; *) echo "stopped, nothing published"; exit 0 ;; esac

gh release create "$TAG" --title "TwinDesk Lite $V" --notes "$NOTES" "$OUT"/*
echo "published: $(gh release view "$TAG" --json url --jq .url)"
