#!/bin/sh
# Builds the Linux collector pieces and the .deb on a Linux host. No root, no installation.
#   scripts/linux/build-collector-package.sh [--no-deb | --object-only]
# Needs: clang, bpftool 7.5 or newer, libbpf-dev 1.4 or newer, a kernel with /sys/kernel/btf/vmlinux, cargo, node + npm (npm ci done), and the
# Tauri build libraries from scripts/linux/linux-setup.sh. Output: build-out/ (collector, bench, bpf object) and the
# .deb under src-tauri/target/release/bundle/deb (or $CARGO_TARGET_DIR).
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
out="$root/build-out"
mkdir -p "$out"

# 1. CO-RE object. vmlinux.h comes from the build host's BTF; CO-RE relocations make the object portable.
# On a system with older tools, build it with --object-only elsewhere from the same commit and name it in MAPIO_BPF_OBJECT.
if [ -n "${MAPIO_BPF_OBJECT:-}" ]; then
  cp "$MAPIO_BPF_OBJECT" "$out/mapio_collector.bpf.o"
else
  cd "$root/src-tauri/ebpf"
  bpftool btf dump file /sys/kernel/btf/vmlinux format c > vmlinux.h
  case $(uname -m) in
    x86_64) arch=x86 ;;
    aarch64) arch=arm64 ;;
    *) echo "unsupported architecture $(uname -m)" >&2; exit 1 ;;
  esac
  clang -O2 -g -fdebug-compilation-dir=/src -ffile-prefix-map="$root=/src" -target bpf -D__TARGET_ARCH_$arch -I. -c mapio_collector.bpf.c -o "$out/mapio_collector.bpf.o"
fi
[ "${1:-}" = "--object-only" ] && exit 0

# 2. Binaries. The Windows-only target-dir in src-tauri/.cargo/config.toml is overridden by CARGO_TARGET_DIR.
cd "$root/src-tauri"
: "${CARGO_TARGET_DIR:=$root/target}"
export CARGO_TARGET_DIR
CARGO_ENCODED_RUSTFLAGS=$(node "$root/scripts/release-flags.mjs")
export CARGO_ENCODED_RUSTFLAGS
cargo build --locked --release --no-default-features --bin mapio-collector --bin mapio-bench
cp "$CARGO_TARGET_DIR/release/mapio-collector" "$CARGO_TARGET_DIR/release/mapio-bench" "$out/"

# 3. The package.
[ "${1:-}" = "--no-deb" ] && exit 0
cd "$root"
node scripts/package-desktop.mjs deb
sh packaging/linux/check-packaging.sh "$(ls -t "$CARGO_TARGET_DIR"/release/bundle/deb/*.deb | head -n1)"
