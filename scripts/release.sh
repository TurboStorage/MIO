#!/bin/sh
# Release files for MapIO (Linux side). Gathers the built .deb and, if present, the Windows NSIS installer into one
# folder, writes SHA256SUMS, and PRINTS the gh release command. It builds nothing, does not run gh, and uploads nothing.
#
# UNSIGNED: the .deb and the installer are not code-signed (no certificate, no repository signing key). The only
# integrity record is SHA256SUMS. Say "unsigned" in the release notes.
#
#   scripts/release.sh [OUT_DIR]     default OUT_DIR: <repo>/release-out/v<version>
#
# Looks for the .deb under $CARGO_TARGET_DIR, <repo>/target and <repo>/src-tauri/target (bundle/deb), and for the
# installer under the same roots (bundle/nsis). The newest match across all roots wins. Each file name must carry the
# version from src-tauri/tauri.conf.json, or the script refuses (a stale build must not ship).
# Run scripts/release.ps1 on Windows for the installer.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$root/src-tauri/tauri.conf.json" | head -n1)
[ -n "$version" ] || { echo "cannot read the version from src-tauri/tauri.conf.json" >&2; exit 1; }
out=${1:-$root/release-out/v$version}

newest() { # newest SUBFOLDER PATTERN: the newest matching file across all known target roots, or nothing
  sub=$1; pat=$2
  set --
  for d in "${CARGO_TARGET_DIR:-}" "$root/target" "$root/src-tauri/target"; do
    [ -n "$d" ] || continue
    for f in "$d"/release/bundle/$sub/$pat; do
      if [ -f "$f" ]; then set -- "$@" "$f"; fi
    done
  done
  [ $# -gt 0 ] || return 0
  ls -t -- "$@" | head -n1
}

deb=$(newest deb '*.deb')
exe=$(newest nsis '*-setup.exe')
[ -n "$deb" ] || [ -n "$exe" ] || { echo "no .deb or installer found; build first (see packaging/linux/README.md)" >&2; exit 1; }

# A stale build must not ship: each file name has to carry the version from tauri.conf.json.
for f in "$deb" "$exe"; do
  [ -n "$f" ] || continue
  case "$(basename "$f")" in
    *"$version"*) ;;
    *) echo "refusing $(basename "$f"): its name lacks the version $version from src-tauri/tauri.conf.json" >&2; exit 1 ;;
  esac
done

mkdir -p "$out"
set --
for f in "$deb" "$exe"; do
  [ -n "$f" ] || continue
  cp -f "$f" "$out/"
  set -- "$@" "$(basename "$f")"
done

# SHA256SUMS lists only the artifacts copied above, in sha256sum's own format, so `sha256sum -c SHA256SUMS` works.
( cd "$out" && sha256sum "$@" > SHA256SUMS )
echo "Wrote $out/SHA256SUMS:"
cat "$out/SHA256SUMS"
list=$(printf '"%s" ' "$@")

cat <<EOF

Unsigned build. Nothing was uploaded. To publish (run it yourself after checking the files), from $out:

gh release create "v$version" --repo TurboStorage/MIO --draft --title "MapIO $version" --notes "Unsigned build. Verify the downloads with SHA256SUMS." $list"SHA256SUMS"

Remove --draft to publish at once. If the tag v$version does not exist yet, gh creates it at the default branch.
EOF
