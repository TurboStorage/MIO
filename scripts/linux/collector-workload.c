// SPDX-License-Identifier: GPL-3.0-or-later
// Deterministic file-I/O workload for checking the Linux collector end to end (scripts/linux/collector-verify.py).
//
//   clang -O2 -o collector-workload collector-workload.c -luring
//   collector-workload                 (prints one JSON line per phase on stdout; the verifier reads them)
//
// Touches only a private directory under /dev/shm (tmpfs) and one under $HOME. It never opens a device node and never
// takes a path from outside. Every phase uses its own file so the verifier can attribute events by path, keeps its
// descriptors open for HOLD_MS after the last call (the collector resolves an fd to a path from /proc/PID/fd after the
// kernel event, so a closed fd is counted as filtered, not delivered) and then sleeps before the next phase.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <liburing.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/uio.h>
#include <unistd.h>

#define N 50          // operations per phase
#define HOLD_MS 1500  // keep descriptors open this long after a phase's last call
#define GAP_MS 700    // quiet time between phases

static char shm_dir[256], home_dir[512];

static void msleep(int ms) { usleep((useconds_t)ms * 1000); }
static void die(const char *what) { fprintf(stderr, "workload: %s: %s\n", what, strerror(errno)); exit(1); }

static long long now_ms(void) {
  struct timespec ts;
  clock_gettime(CLOCK_REALTIME, &ts);  // the collector stamps events with the same clock
  return (long long)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

// One JSON line per phase: what was done, so the verifier knows what to expect. t_ms is taken before the phase's calls.
static void phase(const char *name, const char *syscall_name, const char *category, const char *path, int count,
                  long bytes_each) {
  printf("{\"phase\":\"%s\",\"syscall\":\"%s\",\"category\":\"%s\",\"path\":\"%s\",\"pid\":%d,\"count\":%d,"
         "\"bytes_each\":%ld,\"t_ms\":%lld}\n",
         name, syscall_name, category, path ? path : "", (int)getpid(), count, bytes_each, now_ms());
  fflush(stdout);
}

static void make_data_file(const char *path, size_t size) {
  int fd = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0600);
  if (fd < 0) die("create data file");
  char *buf = malloc(size);
  memset(buf, 'M', size);
  if (write(fd, buf, size) != (ssize_t)size) die("fill data file");
  free(buf);
  fsync(fd);
  close(fd);
}

static void end_phase(void) { msleep(HOLD_MS); }

int main(void) {
  const char *home = getenv("HOME");
  if (!home || home[0] != '/') { fprintf(stderr, "workload: HOME is not set\n"); return 1; }
  snprintf(shm_dir, sizeof shm_dir, "/dev/shm/mapio-wl-%d", (int)getpid());
  snprintf(home_dir, sizeof home_dir, "%s/mapio-wl-%d", home, (int)getpid());
  if (mkdir(shm_dir, 0700) || mkdir(home_dir, 0700)) die("mkdir");
  char p[640], q[640];
  static char buf[1 << 16];
  memset(buf, 'W', sizeof buf);

  // Setup: files the read phases use. The verifier counts these writes as "other" events.
  snprintf(p, sizeof p, "%s/read.bin", shm_dir);       make_data_file(p, 1 << 20);
  snprintf(p, sizeof p, "%s/pread.bin", shm_dir);      make_data_file(p, 1 << 20);
  snprintf(p, sizeof p, "%s/readv.bin", shm_dir);      make_data_file(p, 1 << 20);
  snprintf(p, sizeof p, "%s/uring-read.bin", shm_dir); make_data_file(p, 1 << 20);
  // Descriptors held open from here to the end, for the rename phases (9b): a file, and a file in a directory.
  char cache_a[640], cache_b[640], dir_a[640], dir_b[640], dfile_a[640], dfile_b[640];
  snprintf(cache_a, sizeof cache_a, "%s/cache-a.bin", shm_dir);  snprintf(cache_b, sizeof cache_b, "%s/cache-b.bin", shm_dir);
  snprintf(dir_a, sizeof dir_a, "%s/cache-dir-a", shm_dir);      snprintf(dir_b, sizeof dir_b, "%s/cache-dir-b", shm_dir);
  snprintf(dfile_a, sizeof dfile_a, "%s/f.bin", dir_a);          snprintf(dfile_b, sizeof dfile_b, "%s/f.bin", dir_b);
  make_data_file(cache_a, 1 << 16);
  if (mkdir(dir_a, 0700)) die("mkdir cache-dir-a");
  make_data_file(dfile_a, 1 << 16);
  int cache_fd = open(cache_a, O_RDONLY), dir_fd = open(dfile_a, O_RDONLY);
  if (cache_fd < 0 || dir_fd < 0) die("open cache files");
  msleep(GAP_MS + HOLD_MS);

  // 1. read(2): 4096 bytes x N
  snprintf(p, sizeof p, "%s/read.bin", shm_dir);
  int fd = open(p, O_RDONLY);
  if (fd < 0) die("open read.bin");
  phase("read", "read", "scalar_read", p, N, 4096);
  for (int i = 0; i < N; i++) if (read(fd, buf, 4096) != 4096) die("read");
  end_phase(); close(fd); msleep(GAP_MS);

  // 2. pread64(2): 8192 bytes x N
  snprintf(p, sizeof p, "%s/pread.bin", shm_dir);
  fd = open(p, O_RDONLY);
  if (fd < 0) die("open pread.bin");
  phase("pread", "pread64", "scalar_read", p, N, 8192);
  for (int i = 0; i < N; i++) if (pread(fd, buf, 8192, (off_t)i * 8192) != 8192) die("pread");
  end_phase(); close(fd); msleep(GAP_MS);

  // 3. write(2): 12288 bytes x N (the open itself is one O_CREAT event on this path)
  snprintf(p, sizeof p, "%s/write.bin", shm_dir);
  fd = open(p, O_CREAT | O_WRONLY | O_TRUNC, 0600);
  if (fd < 0) die("open write.bin");
  phase("write", "write", "scalar_write", p, N, 12288);
  for (int i = 0; i < N; i++) if (write(fd, buf, 12288) != 12288) die("write");
  end_phase(); close(fd); msleep(GAP_MS);

  // 4. pwrite64(2): 16384 bytes x N
  snprintf(p, sizeof p, "%s/pwrite.bin", shm_dir);
  fd = open(p, O_CREAT | O_WRONLY | O_TRUNC, 0600);
  if (fd < 0) die("open pwrite.bin");
  phase("pwrite", "pwrite64", "scalar_write", p, N, 16384);
  for (int i = 0; i < N; i++) if (pwrite(fd, buf, 16384, (off_t)i * 16384) != 16384) die("pwrite");
  end_phase(); close(fd); msleep(GAP_MS);

  // 5. readv(2): 3 vectors, 1000+2000+3000 = 6000 bytes x N
  snprintf(p, sizeof p, "%s/readv.bin", shm_dir);
  fd = open(p, O_RDONLY);
  if (fd < 0) die("open readv.bin");
  struct iovec iov[3] = {{buf, 1000}, {buf + 1000, 2000}, {buf + 3000, 3000}};
  phase("readv", "readv", "vectored_read", p, N, 6000);
  for (int i = 0; i < N; i++) if (readv(fd, iov, 3) != 6000) die("readv");
  end_phase(); close(fd); msleep(GAP_MS);

  // 6. writev(2): 6000 bytes x N
  snprintf(p, sizeof p, "%s/writev.bin", shm_dir);
  fd = open(p, O_CREAT | O_WRONLY | O_TRUNC, 0600);
  if (fd < 0) die("open writev.bin");
  phase("writev", "writev", "vectored_write", p, N, 6000);
  for (int i = 0; i < N; i++) if (writev(fd, iov, 3) != 6000) die("writev");
  end_phase(); close(fd); msleep(GAP_MS);

  // 7. io_uring: N reads of 20480 bytes, then N writes of 24576 bytes. The collector has no fd for a completion and no
  // opcode, so the verifier expects category async_read for both (reads and writes alike) and no path.
  {
    struct io_uring ring;
    if (io_uring_queue_init(64, &ring, 0) < 0) die("io_uring_queue_init");
    snprintf(p, sizeof p, "%s/uring-read.bin", shm_dir);
    int rfd = open(p, O_RDONLY);
    snprintf(q, sizeof q, "%s/uring-write.bin", shm_dir);
    int wfd = open(q, O_CREAT | O_WRONLY | O_TRUNC, 0600);
    if (rfd < 0 || wfd < 0) die("open uring files");
    phase("uring_read", "io_uring IORING_OP_READ", "async_read", "", N, 20480);
    for (int i = 0; i < N; i++) {
      struct io_uring_sqe *sqe = io_uring_get_sqe(&ring);
      io_uring_prep_read(sqe, rfd, buf, 20480, ((uint64_t)i * 20480) % ((1u << 20) - 20480));
    }
    io_uring_submit_and_wait(&ring, N);
    struct io_uring_cqe *cqe;
    for (int i = 0; i < N; i++) {
      if (io_uring_wait_cqe(&ring, &cqe) < 0 || cqe->res != 20480) die("uring read completion");
      io_uring_cqe_seen(&ring, cqe);
    }
    end_phase(); msleep(GAP_MS);
    phase("uring_write", "io_uring IORING_OP_WRITE", "async_write", "", N, 24576);
    for (int i = 0; i < N; i++) {
      struct io_uring_sqe *sqe = io_uring_get_sqe(&ring);
      io_uring_prep_write(sqe, wfd, buf, 24576, (uint64_t)i * 24576);
    }
    io_uring_submit_and_wait(&ring, N);
    for (int i = 0; i < N; i++) {
      if (io_uring_wait_cqe(&ring, &cqe) < 0 || cqe->res != 24576) die("uring write completion");
      io_uring_cqe_seen(&ring, cqe);
    }
    end_phase(); close(rfd); close(wfd); io_uring_queue_exit(&ring); msleep(GAP_MS);
  }

  // 8. mmap: a 8 MiB file under $HOME (page cache insertions are not reported for tmpfs): written, synced, evicted
  // with posix_fadvise(DONTNEED), then every page touched through a private read-only mapping.
  {
    const size_t sz = 8u << 20;
    snprintf(p, sizeof p, "%s/mmap.bin", home_dir);
    make_data_file(p, sz);
    fd = open(p, O_RDONLY);
    if (fd < 0) die("open mmap.bin");
    posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED);
    msleep(GAP_MS);
    phase("mmap_read", "mmap + page faults", "mmap_read", "", (int)(sz / 4096), 4096);
    volatile char *m = mmap(NULL, sz, PROT_READ, MAP_SHARED, fd, 0);
    if (m == MAP_FAILED) die("mmap");
    unsigned sum = 0;
    for (size_t off = 0; off < sz; off += 4096) sum += m[off];
    (void)sum;
    end_phase(); munmap((void *)m, sz); close(fd); msleep(GAP_MS);
  }

  // 8b. Non-regular files: 6 x N one-byte reads and writes on a pipe, a socketpair, /dev/null and /dev/zero. None of
  // them may reach the desktop. The kernel side drops them before the ring buffer, and the verifier checks that its skip
  // counter grew by at least the phase's count. The phase waits first so the verifier can read the counter before the
  // first call.
  {
    int pp[2], sp[2];
    if (pipe(pp) || socketpair(AF_UNIX, SOCK_STREAM, 0, sp)) die("pipe/socketpair");
    int nul = open("/dev/null", O_WRONLY), zero = open("/dev/zero", O_RDONLY);
    if (nul < 0 || zero < 0) die("open /dev/null, /dev/zero");
    phase("nonreg", "read/write on pipe, socket, char devices", "none", "", 6 * N, 1);
    msleep(500);
    char c = 'x';
    for (int i = 0; i < N; i++) {
      if (write(pp[1], &c, 1) != 1 || read(pp[0], &c, 1) != 1) die("pipe");
      if (write(sp[0], &c, 1) != 1 || read(sp[1], &c, 1) != 1) die("socketpair");
      if (write(nul, &c, 1) != 1 || read(zero, &c, 1) != 1) die("char devices");
    }
    end_phase();
    close(pp[0]); close(pp[1]); close(sp[0]); close(sp[1]); close(nul); close(zero); msleep(GAP_MS);
  }

  // 9. create (openat O_CREAT), rename (rename, renameat2 and renameat), delete (unlink and unlinkat), N/5 each of the
  // renames, N/5 creates, N/2 deletes by each call.
  {
    int n = N / 5;
    phase("create", "openat O_CREAT|O_EXCL", "create", shm_dir, n, 0);
    for (int i = 0; i < n; i++) {
      snprintf(p, sizeof p, "%s/new-%d.bin", shm_dir, i);
      int c = open(p, O_CREAT | O_EXCL | O_WRONLY, 0600);
      if (c < 0) die("create");
      close(c);
    }
    end_phase(); msleep(GAP_MS);
    phase("rename", "rename", "rename", shm_dir, n, 0);
    for (int i = 0; i < n; i++) {
      snprintf(p, sizeof p, "%s/new-%d.bin", shm_dir, i);
      snprintf(q, sizeof q, "%s/renamed-%d.bin", shm_dir, i);
      if (syscall(SYS_rename, p, q)) die("rename");
    }
    end_phase(); msleep(GAP_MS);
    phase("renameat2", "renameat2", "rename", shm_dir, n, 0);
    for (int i = 0; i < n; i++) {
      snprintf(p, sizeof p, "%s/renamed-%d.bin", shm_dir, i);
      snprintf(q, sizeof q, "%s/renamed2-%d.bin", shm_dir, i);
      if (syscall(SYS_renameat2, AT_FDCWD, p, AT_FDCWD, q, 0)) die("renameat2");
    }
    end_phase(); msleep(GAP_MS);
    phase("renameat", "renameat", "rename", shm_dir, n, 0);
    for (int i = 0; i < n; i++) {
      snprintf(p, sizeof p, "%s/renamed2-%d.bin", shm_dir, i);
      snprintf(q, sizeof q, "%s/renamed3-%d.bin", shm_dir, i);
      if (syscall(SYS_renameat, AT_FDCWD, p, AT_FDCWD, q)) die("renameat");
    }
    end_phase(); msleep(GAP_MS);
    phase("unlink", "unlink", "delete", shm_dir, n / 2, 0);
    for (int i = 0; i < n / 2; i++) {
      snprintf(p, sizeof p, "%s/renamed3-%d.bin", shm_dir, i);
      if (syscall(SYS_unlink, p)) die("unlink");
    }
    end_phase(); msleep(GAP_MS);
    phase("unlinkat", "unlinkat", "delete", shm_dir, n - n / 2, 0);
    for (int i = n / 2; i < n; i++) {
      snprintf(p, sizeof p, "%s/renamed3-%d.bin", shm_dir, i);
      if (syscall(SYS_unlinkat, AT_FDCWD, p, 0)) die("unlinkat");
    }
    end_phase(); msleep(GAP_MS);
  }

  // 9b. A descriptor kept open across the rename of its file, and across the rename of the directory it lives in. A rename
  // keeps the inode, so the path the collector resolved for the descriptor earlier must not be trusted after it: the reads
  // after the rename must be named by the new path. Each step waits 100 ms (ten consumer periods), so the earlier reads have
  // been named, and remembered, before the rename happens.
  {
    char buf[4096];
    phase("cache_read_old", "pread64", "scalar_read", cache_a, N, 4096);
    for (int i = 0; i < N; i++) if (pread(cache_fd, buf, sizeof buf, 0) != (ssize_t)sizeof buf) die("cache pread");
    msleep(100);
    phase("cache_rename", "rename", "rename", shm_dir, 1, 0);
    if (syscall(SYS_rename, cache_a, cache_b)) die("rename cache-a");
    msleep(100);
    phase("cache_read_new", "pread64", "scalar_read", cache_b, N, 4096);
    for (int i = 0; i < N; i++) if (pread(cache_fd, buf, sizeof buf, 0) != (ssize_t)sizeof buf) die("cache pread 2");
    end_phase(); msleep(GAP_MS);
    phase("cache_dir_read_old", "pread64", "scalar_read", dfile_a, N, 4096);
    for (int i = 0; i < N; i++) if (pread(dir_fd, buf, sizeof buf, 0) != (ssize_t)sizeof buf) die("dir pread");
    msleep(100);
    phase("cache_dir_rename", "rename", "rename", shm_dir, 1, 0);
    if (syscall(SYS_rename, dir_a, dir_b)) die("rename cache-dir-a");
    msleep(100);
    phase("cache_dir_read_new", "pread64", "scalar_read", dfile_b, N, 4096);
    for (int i = 0; i < N; i++) if (pread(dir_fd, buf, sizeof buf, 0) != (ssize_t)sizeof buf) die("dir pread 2");
    end_phase(); close(cache_fd); close(dir_fd); msleep(GAP_MS);
  }

  // Cleanup: the private directories only (every name below was made by this process). Its own phase, so the verifier
  // does not count these unlinks against the last test phase.
  phase("cleanup", "unlink", "", "", 0, 0);
  const char *rm_names[] = {"read.bin", "pread.bin", "readv.bin", "uring-read.bin", "write.bin", "pwrite.bin",
                            "writev.bin", "uring-write.bin"};
  for (size_t i = 0; i < sizeof rm_names / sizeof *rm_names; i++) {
    snprintf(p, sizeof p, "%s/%s", shm_dir, rm_names[i]);
    unlink(p);
  }
  unlink(cache_b);
  unlink(dfile_b);
  rmdir(dir_b);
  snprintf(p, sizeof p, "%s/mmap.bin", home_dir);
  unlink(p);
  rmdir(shm_dir);
  rmdir(home_dir);
  printf("{\"phase\":\"done\",\"pid\":%d,\"t_ms\":%lld}\n", (int)getpid(), now_ms());
  return 0;
}
