#!/usr/bin/env bash
# Timing-contract validation on a bare-metal Linux host.
#
# What it does, and what it never does:
#   - runs the MapIO library tests (timing invariants with a fake clock, the io_uring accept-stamp test, the
#     engine-calibration floor, the NVMe passthrough encoders and the fixture-only passthrough failure) with the test
#     root on /dev/shm, a RAM disk. No real drive is opened, no NVMe or SMART command is sent, no benchmark runs
#     against a device.
#   - runs the engine-calibration floor (io_uring IORING_OP_NOP through the same ring setup) and prints its JSON.
#
# Usage: scripts/linux/timing-validate.sh [OPS] [BATCH]
#   OPS    no-op I/Os for the calibration (default 200000)
#   BATCH  I/Os per io_uring_enter for the calibration, 1 to 64 (default 32)
set -euo pipefail

OPS="${1:-200000}"
BATCH="${2:-32}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="$ROOT/src-tauri"
TEST_DIR="/dev/shm/mapio-timing-$$"
TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/mapio-target-timing}"

if [ ! -d /dev/shm ] || [ ! -w /dev/shm ]; then
  echo "timing-validate: /dev/shm is not writable; this check needs a RAM disk test root" >&2
  exit 2
fi

mkdir -p "$TEST_DIR"
cleanup() { rm -rf "$TEST_DIR"; }
trap cleanup EXIT

echo "== library tests (test root $TEST_DIR, RAM disk)"
(
  cd "$SRC"
  MAPIO_TEST_DIR="$TEST_DIR" CARGO_TARGET_DIR="$TARGET_DIR" \
    cargo test --no-default-features --lib --release --offline 2>&1 | tee "$TEST_DIR/lib-tests.txt" | tail -8
)
if ! grep -q "test result: ok" "$TEST_DIR/lib-tests.txt"; then
  echo "timing-validate: library tests did not pass; see the output above" >&2
  exit 1
fi

echo "== timing and passthrough checks by name"
grep -E "timing_check|accept_stamp|engine_calibrate|nvme_passthrough" "$TEST_DIR/lib-tests.txt" | grep -E "\.\.\. (ok|FAILED)" || true

echo "== engine-calibration floor: $OPS no-op I/Os, batch $BATCH"
(
  cd "$SRC"
  CARGO_TARGET_DIR="$TARGET_DIR" cargo run --no-default-features --release --offline --bin mapio-bench -- \
    engine-calibrate --ops "$OPS" --batch "$BATCH"
)
echo "timing-validate: done (no device was opened)"
