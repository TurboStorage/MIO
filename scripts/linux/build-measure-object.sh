#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the measurement variant of the CO-RE object (-DMAPIO_MEASURE: stats[5] selects "probes return at entry" or "no ring
# buffer") next to the shipped one. Never installed by the package; scripts/linux/collector-arms.py swaps it in for a run.
#   scripts/linux/build-measure-object.sh        -> build-out/mapio_collector.measure.bpf.o
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
out="$root/build-out"
mkdir -p "$out"
cd "$root/src-tauri/ebpf"
[ -f vmlinux.h ] || bpftool btf dump file /sys/kernel/btf/vmlinux format c > vmlinux.h
case $(uname -m) in
  x86_64) arch=x86 ;;
  aarch64) arch=arm64 ;;
  *) echo "unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac
clang -O2 -g -target bpf -D__TARGET_ARCH_$arch -DMAPIO_MEASURE -I. -c mapio_collector.bpf.c -o "$out/mapio_collector.measure.bpf.o"
echo "$out/mapio_collector.measure.bpf.o"
