// SPDX-License-Identifier: GPL-3.0-or-later
// Worst case for a per-syscall tracer: two processes bounce one byte through a pair of pipes for a fixed time, so almost
// every instruction is a read or write syscall on a file the collector does not report.
//
//   clang -O2 -o collector-pingpong collector-pingpong.c
//   collector-pingpong SECONDS [CPU_A CPU_B]      prints one JSON line: round trips, per second, p50/p99 round-trip ns
//
// Touches no file and no device.
#define _GNU_SOURCE
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define BUCKET_NS 100
#define BUCKETS 20000  // 0 .. 2 ms; slower round trips land in the last bucket

static uint64_t now_ns(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (uint64_t)ts.tv_sec * 1000000000ull + ts.tv_nsec;
}

static void pin(int cpu) {
  if (cpu < 0) return;
  cpu_set_t set;
  CPU_ZERO(&set);
  CPU_SET(cpu, &set);
  sched_setaffinity(0, sizeof set, &set);
}

int main(int argc, char **argv) {
  int seconds = argc > 1 ? atoi(argv[1]) : 10;
  int cpu_a = argc > 3 ? atoi(argv[2]) : -1, cpu_b = argc > 3 ? atoi(argv[3]) : -1;
  int ab[2], ba[2];
  if (pipe(ab) || pipe(ba)) return 1;
  pid_t child = fork();
  if (child < 0) return 1;
  char c = 'p';
  if (child == 0) {
    pin(cpu_b);
    close(ab[1]);  // else the parent's close() below never gives this read an end of file
    close(ba[0]);
    while (read(ab[0], &c, 1) == 1) if (write(ba[1], &c, 1) != 1) break;
    _exit(0);
  }
  pin(cpu_a);
  close(ab[0]);
  close(ba[1]);
  static uint32_t hist[BUCKETS];
  uint64_t trips = 0, end = now_ns() + (uint64_t)seconds * 1000000000ull, start = now_ns();
  for (;;) {
    uint64_t t0 = now_ns();
    if (t0 >= end) break;
    if (write(ab[1], &c, 1) != 1 || read(ba[0], &c, 1) != 1) break;
    uint64_t b = (now_ns() - t0) / BUCKET_NS;
    hist[b >= BUCKETS ? BUCKETS - 1 : b]++;
    trips++;
  }
  double secs = (now_ns() - start) / 1e9;
  close(ab[1]);
  waitpid(child, NULL, 0);
  uint64_t seen = 0, p50 = 0, p99 = 0;
  for (int i = 0; i < BUCKETS; i++) {
    seen += hist[i];
    if (!p50 && seen * 2 >= trips) p50 = (uint64_t)(i + 1) * BUCKET_NS;
    if (!p99 && seen * 100 >= trips * 99) { p99 = (uint64_t)(i + 1) * BUCKET_NS; break; }
  }
  printf("{\"round_trips\":%llu,\"per_second\":%.1f,\"p50_ns\":%llu,\"p99_ns\":%llu}\n", (unsigned long long)trips, trips / secs,
         (unsigned long long)p50, (unsigned long long)p99);
  return 0;
}
