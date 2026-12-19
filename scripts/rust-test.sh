#!/bin/sh
# Linux twin of rust-test.ps1: runs MapIO's Rust library tests in a separate build folder, with file I/O only on a
# test drive, each run in its own subfolder that is removed afterwards (leftovers are named by group first).
# Usage:  sh scripts/rust-test.sh [filter]
#   MAPIO_TEST_SERIALS  comma-separated serials of the test drives this run may write to. This public script holds no
#                       serial: supply it explicitly for tests that need a device serial.
#   MAPIO_TEST_DIR      folder on a test drive. If set, the disk behind it must have an allowed serial or the script refuses.
#                       If MAPIO_TEST_SERIALS is unset and MAPIO_TEST_DIR is set, the script refuses (exit 3).
#                       If both are unset, file-I/O tests skip and no disk is touched.
#   CARGO_TARGET_DIR    build folder (default: $HOME/target-mapio-test)
# Runs only the library tests. The #[ignore]d hardware tests are skipped, and nothing here starts a benchmark.

FILTER="$1"
ROOT=$(cd "$(dirname "$0")/.." && pwd)

[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
if ! command -v cargo >/dev/null 2>&1; then
  echo "Could not find cargo. Install Rust from https://rustup.rs, then run this again." >&2
  exit 2
fi
echo "Using cargo: $(command -v cargo)"; cargo --version

TEST_SERIALS=$(printf '%s' "$MAPIO_TEST_SERIALS" | tr ',' ' ')
if [ -z "$TEST_SERIALS" ]; then
  if [ -n "$MAPIO_TEST_DIR" ]; then
    echo "MAPIO_TEST_DIR is set but MAPIO_TEST_SERIALS is not, so the disk behind it cannot be checked. Refusing to run." >&2
    exit 3
  fi
  echo "MAPIO_TEST_SERIALS is not set: no disk is searched, and file-I/O tests will skip."
else
  # File-I/O tests use only MAPIO_TEST_DIR. It must exist and sit on a disk with an allowed serial; otherwise refuse (exit 3),
  # because the tests would otherwise skip their file I/O silently.
  if [ -z "$MAPIO_TEST_DIR" ] || [ ! -d "$MAPIO_TEST_DIR" ]; then
    echo "MAPIO_TEST_DIR is not set to an existing folder on an allowed test drive (MAPIO_TEST_SERIALS). Refusing to run." >&2
    exit 3
  fi
  SRC=$(findmnt -no SOURCE --target "$MAPIO_TEST_DIR" 2>/dev/null)
  DISK=$(lsblk -no PKNAME "$SRC" 2>/dev/null | head -1)
  SERIAL=$(cat "/sys/block/$DISK/device/serial" 2>/dev/null | tr -d ' ')
  case " $TEST_SERIALS " in
    *" $SERIAL "*) ;;
    *) echo "MAPIO_TEST_DIR ($MAPIO_TEST_DIR, $SRC, disk ${DISK:-?} serial ${SERIAL:-?}) is not on an allowed test drive (MAPIO_TEST_SERIALS). Refusing to run." >&2
       exit 3 ;;
  esac
fi

# Each run works in its own subfolder, removed after cargo; the base folder is put back in MAPIO_TEST_DIR before exit.
RUN_DIR=""
if [ -n "$MAPIO_TEST_DIR" ]; then
  BASE="$MAPIO_TEST_DIR"
  RUN_DIR="$BASE/run-$(date +%Y%m%d-%H%M%S)-$$"
  mkdir -p "$RUN_DIR" || exit 3
  export MAPIO_TEST_DIR="$RUN_DIR"
fi
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/target-mapio-test}"
echo "MAPIO_TEST_DIR: ${MAPIO_TEST_DIR:-(unset: file-I/O tests skip)}"
echo "Build folder: $CARGO_TARGET_DIR (the normal project build output is not used or changed)"

cd "$ROOT/src-tauri" || exit 2
echo; echo "cargo test --lib --release $FILTER"
cargo test --lib --release $FILTER
CODE=$?

if [ -n "$RUN_DIR" ]; then
  LEFT=$(find "$RUN_DIR" -type f 2>/dev/null | wc -l)
  if [ "$LEFT" -gt 0 ]; then
    echo "Tests left $LEFT file(s), $(du -sh "$RUN_DIR" | cut -f1), in $RUN_DIR; removing them. By top folder:"
    find "$RUN_DIR" -type f | sed "s|^$RUN_DIR/||; s|/.*||; s/[0-9][0-9]*/N/g" | sort | uniq -c | sort -rn | head -15
  fi
  rm -rf "$RUN_DIR"
  [ -e "$RUN_DIR" ] && echo "Could not remove $RUN_DIR (a file is still open)."
  export MAPIO_TEST_DIR="$BASE"
fi

echo
if [ "$CODE" -eq 0 ]; then echo "Rust tests passed."; else echo "Rust tests FAILED or did not build (exit $CODE). Scroll up for the first error."; fi
exit $CODE
