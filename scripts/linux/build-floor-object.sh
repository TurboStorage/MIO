#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the measurement object that answers "what does the raw_syscalls/sys_enter hook cost by itself?": the same collector
# object with only tp_raw_enter_path loaded, and that program returning at its first instruction. Every other program gets a
# "?" section prefix, which makes libbpf skip loading it, so the collector's own attach loop reports it as not attached and
# carries on. A -DMAPIO_MEASURE object (collector-arms.py swaps it in with --measure-obj and runs the full_py arm against off).
#   scripts/linux/build-floor-object.sh    -> build-out/mapio_collector.floor.bpf.o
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
tmp=$(mktemp mapio_floor.XXXXXX.bpf.c)
trap 'rm -f "$tmp"' EXIT
sed -e 's|SEC("tracepoint/syscalls/|SEC("?tracepoint/syscalls/|' \
    -e 's|SEC("tracepoint/io_uring/|SEC("?tracepoint/io_uring/|' \
    -e 's|SEC("tracepoint/filemap/|SEC("?tracepoint/filemap/|' \
    -e 's|^    long sc = ctx->id;|    return 0; /* floor build */ long sc = ctx->id;|' mapio_collector.bpf.c > "$tmp"
grep -q 'floor build' "$tmp" || { echo "the raw_syscalls program was not found" >&2; exit 1; }
clang -O2 -g -target bpf -D__TARGET_ARCH_$arch -DMAPIO_MEASURE -I. -c "$tmp" -o "$out/mapio_collector.floor.bpf.o"
echo "$out/mapio_collector.floor.bpf.o"
