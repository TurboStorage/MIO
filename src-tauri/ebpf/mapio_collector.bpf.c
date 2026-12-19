// SPDX-License-Identifier: GPL-2.0 OR Apache-2.0
// MapIO CO-RE eBPF file-activity collector.
// Compile on Linux with BTF:
//   bpftool btf dump file /sys/kernel/btf/vmlinux format c > vmlinux.h
//   clang -O2 -g -target bpf -D__TARGET_ARCH_x86 -I. -c mapio_collector.bpf.c -o mapio_collector.bpf.o

#include "vmlinux.h"
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_tracing.h>
#include <bpf/bpf_core_read.h>

char LICENSE[] SEC("license") = "Dual BSD/GPL";

#define MAX_NAME_LEN 128

enum mapio_cat {
    CAT_SCALAR_READ    = 1,
    CAT_SCALAR_WRITE   = 2,
    CAT_VECTORED_READ  = 3,
    CAT_VECTORED_WRITE = 4,
    CAT_ASYNC_READ     = 5,
    CAT_ASYNC_WRITE    = 6,
    CAT_MMAP_READ      = 7,
    CAT_MMAP_WRITE     = 8,
    CAT_CREATE         = 9,
    CAT_DELETE         = 10,
    CAT_RENAME         = 11,
};

struct mapio_bpf_event {
    __u32 pid;
    __s32 fd;
    __u32 bytes;
    __u8  category;
    __u8  _pad[3];
    char  name[MAX_NAME_LEN];
    __u64 ts_ns;            // bpf_ktime_get_ns() when the call happened (CLOCK_MONOTONIC): the reader comes by every few ms
    __u64 ino;              // i_ino and s_dev of the file the descriptor named (0, 0 when the walk failed): the reader
    __u32 dev;              // keeps the path it resolved for (pid, fd) while these still match
    __u32 _pad2;
};
// The userspace decoder (BpfEventRecord in linux_collector_core.rs) reads these offsets; its tests assert the same numbers.
_Static_assert(__builtin_offsetof(struct mapio_bpf_event, category) == 12, "category offset");
_Static_assert(__builtin_offsetof(struct mapio_bpf_event, name) == 16, "name offset");
_Static_assert(__builtin_offsetof(struct mapio_bpf_event, ts_ns) == 144, "ts_ns offset");
_Static_assert(__builtin_offsetof(struct mapio_bpf_event, ino) == 152, "ino offset");
_Static_assert(__builtin_offsetof(struct mapio_bpf_event, dev) == 160, "dev offset");
_Static_assert(sizeof(struct mapio_bpf_event) == 168, "record size");

// Records are submitted with BPF_RB_NO_WAKEUP: the kernel's default wakes the reader (an irq_work, a self-interrupt on x86)
// for each record whenever the reader is caught up, which a reader that comes by every 10 ms never needs.
struct {
    __uint(type, BPF_MAP_TYPE_RINGBUF);
    __uint(max_entries, 4 * 1024 * 1024); // 4 MiB ring buffer
} events SEC(".maps");

struct {
    __uint(type, BPF_MAP_TYPE_ARRAY);
    __uint(max_entries, 8);
    __type(key, __u32);
    __type(value, __u64);
} stats SEC(".maps"); // 0 = self_pid, 1 = lost_events (ring full), 2 = path events submitted, 3 = path reads that failed,
                      // 4 = read/write calls on files that are neither regular nor block devices, dropped before the ring,
                      // 5 = measurement mode (scripts/linux/collector-arms.py; only a -DMAPIO_MEASURE object reads it, see below)

// The call that is in progress on this thread: its descriptor and the inode behind it, resolved once at entry.
struct active_call {
    __s32 fd;
    __u32 dev;
    __u64 ino;
    __u32 active; // 1 between the enter and the exit probe of a call somebody wants to see
    __u32 _pad;
};
_Static_assert(sizeof(struct active_call) == 24, "active_call size");

// Task-local storage: found through the task itself, with no hashing and no bucket lock, and freed with the task. A per-CPU
// array would be cheaper still but is wrong here: a read that sleeps (a page-cache miss, a pipe) resumes on another CPU, and
// another thread's call can start on the same CPU meanwhile. Needs kernel 5.11.
struct {
    __uint(type, BPF_MAP_TYPE_TASK_STORAGE);
    __uint(map_flags, BPF_F_NO_PREALLOC);
    __type(key, int);
    __type(value, struct active_call);
} active_fd SEC(".maps");

// bpf_get_current_task_btf() and bpf_task_storage_get() declared with void * for the task: the helpers' own prototypes name
// struct task_struct, which would drag
// the kernel's whole task type graph into this object's BTF (about 1 MB instead of 90 KB).
static void *(*const current_task_btf)(void) = (void *)BPF_FUNC_get_current_task_btf;
static void *(*const task_storage_get)(void *map, void *task, void *value, __u64 flags) = (void *)BPF_FUNC_task_storage_get;

static __always_inline bool is_self(__u32 pid) {
    __u32 key = 0;
    __u64 *self_pid = bpf_map_lookup_elem(&stats, &key);
    return self_pid && *self_pid != 0 && *self_pid == pid;
}

// Measurement arms (scripts/linux/collector-arms.py). Built only with -DMAPIO_MEASURE: the shipped object has none of this, so
// it costs the shipped probes nothing. stats[5] is written with `bpftool map update` (root), never by the collector or a client:
//   0 full (what the shipped object always does), 1 every probe returns at once, 2 everything but the ring buffer
//   (descriptor walk and maps run, no record is reserved); 3 and 4 are userspace modes the BPF side treats as 0.
#ifdef MAPIO_MEASURE
// collector-arms.py greps the object for this text to refuse a run against the shipped object.
const volatile char mapio_measure_build[] __attribute__((used)) = "MAPIO_MEASURE_BUILD";
static __always_inline __u64 measure_mode(void) {
    __u32 key = 5;
    __u64 *m = bpf_map_lookup_elem(&stats, &key);
    return m ? *m : 0;
}
#define RETURN_IF_MEASURE_ENTRY() do { if (measure_mode() == 1) return 0; } while (0)
#define MEASURE_NO_RING() (measure_mode() == 2)
#else
#define RETURN_IF_MEASURE_ENTRY() do { } while (0)
#define MEASURE_NO_RING() 0
#endif

// include/uapi/linux/stat.h: S_IFMT 0170000, S_IFREG 0100000, S_IFBLK 0060000.
#define MAPIO_S_IFMT  0170000
#define MAPIO_S_IFREG 0100000
#define MAPIO_S_IFBLK 0060000

// Only the fields this walk reads, as CO-RE "flavors" (the ___m suffix is ignored when relocating). Naming the kernel's
// own task_struct and file here would drag their whole type graph into the object's BTF (about 1 MB instead of 60 KB).
struct super_block___m { unsigned int s_dev; } __attribute__((preserve_access_index));
struct inode___m { unsigned short i_mode; unsigned long i_ino; struct super_block___m *i_sb; } __attribute__((preserve_access_index));
struct file___m { struct inode___m *f_inode; } __attribute__((preserve_access_index));
struct fdtable___m { unsigned int max_fds; struct file___m **fd; } __attribute__((preserve_access_index));
struct files_struct___m { struct fdtable___m *fdt; } __attribute__((preserve_access_index));
struct task_struct___m { struct files_struct___m *files; } __attribute__((preserve_access_index));

// The calling task's descriptor `fd` -> its inode. NULL when the descriptor cannot be resolved (closed meanwhile, out of
// range): such an event is kept, because the desktop resolves the path itself and drops what it cannot resolve.
// Where the kernel has bpf_rdonly_cast (5.19) the walk is direct BTF loads: task->files->fdt->max_fds and ->fd are plain
// loads the verifier checks against the kernel's own types (a fault reads as 0), and only the fd table slot needs one
// helper call, because it is a pointer to a pointer. Older kernels take the BPF_CORE_READ chain, one helper call per hop.
// The inode comes back as a BTF pointer on the fast path and as a plain address on the slow one; inode_wanted reads it
// accordingly.
static __always_inline struct inode___m *fd_inode(__s32 fd) {
    struct task_struct___m *task = current_task_btf();
    if (bpf_ksym_exists(bpf_rdonly_cast)) {
        struct fdtable___m *fdt = task->files->fdt;
        if (!fdt || fd < 0 || (__u32)fd >= fdt->max_fds) return NULL;
        struct file___m **fds = fdt->fd;
        struct file___m *f = NULL;
        if (!fds || bpf_probe_read_kernel(&f, sizeof(f), fds + fd) || !f) return NULL;
        struct file___m *file = bpf_core_cast(f, struct file___m);
        return file->f_inode;
    }
    struct fdtable___m *fdt = BPF_CORE_READ(task, files, fdt);
    if (!fdt || fd < 0 || (__u32)fd >= BPF_CORE_READ(fdt, max_fds)) return NULL;
    struct file___m **fds = BPF_CORE_READ(fdt, fd);
    struct file___m *f = NULL;
    if (!fds || bpf_probe_read_kernel(&f, sizeof(f), fds + fd) || !f) return NULL;
    return BPF_CORE_READ(f, f_inode);
}

static __always_inline void count_skip(void) {
    __u32 key = 4;
    __u64 *skipped = bpf_map_lookup_elem(&stats, &key);
    if (skipped) __sync_fetch_and_add(skipped, 1);
}

// What the descriptor names, from the inode already looked up: `fd_inode` result. Returns false for a call nobody wants to see
// (a pipe, socket, character device or directory: nothing the desktop would show). A descriptor that cannot be resolved
// (closed meanwhile, out of range) is kept with ino 0, because the desktop resolves the path itself and drops what it cannot.
static __always_inline bool inode_wanted(struct inode___m *inode, __u32 *dev, __u64 *ino) {
    *dev = 0;
    *ino = 0;
    if (!inode) return true;
    if (bpf_ksym_exists(bpf_rdonly_cast)) {
        int mode = inode->i_mode;
        if ((mode & MAPIO_S_IFMT) != MAPIO_S_IFREG && (mode & MAPIO_S_IFMT) != MAPIO_S_IFBLK) return false;
        struct super_block___m *sb = inode->i_sb;
        *ino = (__u64)inode->i_ino;
        *dev = sb ? (__u32)sb->s_dev : 0;
        return true;
    }
    int mode = (int)BPF_CORE_READ(inode, i_mode);
    if ((mode & MAPIO_S_IFMT) != MAPIO_S_IFREG && (mode & MAPIO_S_IFMT) != MAPIO_S_IFBLK) return false;
    struct super_block___m *sb = BPF_CORE_READ(inode, i_sb);
    *ino = (__u64)BPF_CORE_READ(inode, i_ino);
    *dev = sb ? (__u32)BPF_CORE_READ(sb, s_dev) : 0;
    return true;
}

static __always_inline void emit_fd_event(__u32 pid, __s32 fd, __u64 bytes, __u8 category, __u64 ino, __u32 dev) {
    if (MEASURE_NO_RING()) return;
    struct mapio_bpf_event *e = bpf_ringbuf_reserve(&events, sizeof(*e), 0);
    if (!e) {
        __u32 key = 1;
        __u64 *lost = bpf_map_lookup_elem(&stats, &key);
        if (lost) __sync_fetch_and_add(lost, 1);
        return;
    }
    e->pid = pid;
    e->fd = fd;
    e->bytes = bytes > 0xFFFFFFFFULL ? 0xFFFFFFFFU : (__u32)bytes;
    e->category = category;
    e->_pad[0] = 0; e->_pad[1] = 0; e->_pad[2] = 0;
    e->name[0] = '\0';
    e->ts_ns = bpf_ktime_get_ns();
    e->ino = ino;
    e->dev = dev;
    e->_pad2 = 0;
    bpf_ringbuf_submit(e, BPF_RB_NO_WAKEUP);
}

static __always_inline void emit_path_event(__u32 pid, const char *user_path, __u8 category) {
    if (MEASURE_NO_RING()) return;
    struct mapio_bpf_event *e = bpf_ringbuf_reserve(&events, sizeof(*e), 0);
    if (!e) {
        __u32 key = 1;
        __u64 *lost = bpf_map_lookup_elem(&stats, &key);
        if (lost) __sync_fetch_and_add(lost, 1);
        return;
    }
    e->pid = pid;
    e->fd = -1;
    e->bytes = 0;
    e->category = category;
    e->_pad[0] = 0; e->_pad[1] = 0; e->_pad[2] = 0;
    e->name[0] = '\0';
    e->ts_ns = bpf_ktime_get_ns();
    e->ino = 0; e->dev = 0; e->_pad2 = 0;
    long n = user_path ? bpf_probe_read_user_str(e->name, sizeof(e->name), user_path) : -1;
    __u32 key = n > 1 ? 2 : 3; // a name of just the NUL (n == 1) is as useless as a failed read
    __u64 *counter = bpf_map_lookup_elem(&stats, &key);
    if (counter) __sync_fetch_and_add(counter, 1);
    if (n <= 1) {
        bpf_ringbuf_discard(e, BPF_RB_NO_WAKEUP);
        return;
    }
    bpf_ringbuf_submit(e, BPF_RB_NO_WAKEUP);
}

// --- Scalar & Vectored Read/Write ---
// Every probe is a one-line wrapper over the same two inline bodies: libbpf refuses a call from one program into
// another section's function, so a body shared through an ordinary function only works while the compiler inlines it.

// Remember the descriptor of the call that is starting; the exit probe turns it into an event if the call succeeds.
static __always_inline int enter_fd(struct trace_event_raw_sys_enter *ctx) {
    RETURN_IF_MEASURE_ENTRY();
    __u64 id = bpf_get_current_pid_tgid();
    if (is_self(id >> 32)) return 0;
    void *task = current_task_btf();
    struct active_call *call = task_storage_get(&active_fd, task, 0, 0);
    __s32 fd = (__s32)ctx->args[0];
    __u32 dev = 0;
    __u64 ino = 0;
    if (fd >= 0 && !inode_wanted(fd_inode(fd), &dev, &ino)) {
        count_skip();
        if (call) call->active = 0; // a call that never reached its exit probe must not leave this one reported
        return 0;
    }
    if (!call) {
        call = task_storage_get(&active_fd, task, 0, BPF_LOCAL_STORAGE_GET_F_CREATE);
        if (!call) return 0;
    }
    call->fd = fd;
    call->dev = dev;
    call->ino = ino;
    call->active = 1;
    return 0;
}

static __always_inline int exit_fd(struct trace_event_raw_sys_exit *ctx, __u8 category) {
    RETURN_IF_MEASURE_ENTRY();
    __u64 id = bpf_get_current_pid_tgid();
    void *task = current_task_btf();
    struct active_call *call = task_storage_get(&active_fd, task, 0, 0);
    if (!call || !call->active) return 0;
    call->active = 0;
    if (ctx->ret > 0) emit_fd_event(id >> 32, call->fd, (__u64)ctx->ret, category, call->ino, call->dev);
    return 0;
}

SEC("tracepoint/syscalls/sys_enter_read")
int tp_enter_read(struct trace_event_raw_sys_enter *ctx) { return enter_fd(ctx); }

SEC("tracepoint/syscalls/sys_exit_read")
int tp_exit_read(struct trace_event_raw_sys_exit *ctx) { return exit_fd(ctx, CAT_SCALAR_READ); }

SEC("tracepoint/syscalls/sys_enter_pread64")
int tp_enter_pread64(struct trace_event_raw_sys_enter *ctx) { return enter_fd(ctx); }

SEC("tracepoint/syscalls/sys_exit_pread64")
int tp_exit_pread64(struct trace_event_raw_sys_exit *ctx) { return exit_fd(ctx, CAT_SCALAR_READ); }

SEC("tracepoint/syscalls/sys_enter_write")
int tp_enter_write(struct trace_event_raw_sys_enter *ctx) { return enter_fd(ctx); }

SEC("tracepoint/syscalls/sys_exit_write")
int tp_exit_write(struct trace_event_raw_sys_exit *ctx) { return exit_fd(ctx, CAT_SCALAR_WRITE); }

SEC("tracepoint/syscalls/sys_enter_pwrite64")
int tp_enter_pwrite64(struct trace_event_raw_sys_enter *ctx) { return enter_fd(ctx); }

SEC("tracepoint/syscalls/sys_exit_pwrite64")
int tp_exit_pwrite64(struct trace_event_raw_sys_exit *ctx) { return exit_fd(ctx, CAT_SCALAR_WRITE); }

SEC("tracepoint/syscalls/sys_enter_readv")
int tp_enter_readv(struct trace_event_raw_sys_enter *ctx) { return enter_fd(ctx); }

SEC("tracepoint/syscalls/sys_exit_readv")
int tp_exit_readv(struct trace_event_raw_sys_exit *ctx) { return exit_fd(ctx, CAT_VECTORED_READ); }

SEC("tracepoint/syscalls/sys_enter_writev")
int tp_enter_writev(struct trace_event_raw_sys_enter *ctx) { return enter_fd(ctx); }

SEC("tracepoint/syscalls/sys_exit_writev")
int tp_exit_writev(struct trace_event_raw_sys_exit *ctx) { return exit_fd(ctx, CAT_VECTORED_WRITE); }

// --- Async io_uring completions ---
// A completion carries no opcode, so io_uring_submit_req records the category per request first. Only read and write
// opcodes are reported (a completed openat or accept has a result that is not a byte count).
struct {
    __uint(type, BPF_MAP_TYPE_LRU_HASH);
    __uint(max_entries, 16384);
    __type(key, __u64); // struct io_kiocb *
    __type(value, __u8); // mapio_cat
} uring_cat SEC(".maps");

// enum io_uring_op values (include/uapi/linux/io_uring.h): READV 1, WRITEV 2, READ_FIXED 4, WRITE_FIXED 5, READ 22, WRITE 23.
static __always_inline __u8 uring_category(__u8 opcode) {
    switch (opcode) {
    case 1: case 4: case 22: return CAT_ASYNC_READ;
    case 2: case 5: case 23: return CAT_ASYNC_WRITE;
    default: return 0;
    }
}

SEC("tracepoint/io_uring/io_uring_submit_req")
int tp_io_uring_submit(struct trace_event_raw_io_uring_submit_req *ctx) {
    RETURN_IF_MEASURE_ENTRY();
    __u32 pid = bpf_get_current_pid_tgid() >> 32;
    if (is_self(pid)) return 0;
    __u8 cat = uring_category(BPF_CORE_READ(ctx, opcode));
    if (!cat) return 0;
    __u64 req = (__u64)BPF_CORE_READ(ctx, req);
    bpf_map_update_elem(&uring_cat, &req, &cat, BPF_ANY);
    return 0;
}

SEC("tracepoint/io_uring/io_uring_complete")
int tp_io_uring_complete(struct trace_event_raw_io_uring_complete *ctx) {
    RETURN_IF_MEASURE_ENTRY();
    __u64 req = (__u64)BPF_CORE_READ(ctx, req);
    __u8 *cat = bpf_map_lookup_elem(&uring_cat, &req);
    if (!cat) return 0;
    __u8 category = *cat;
    bpf_map_delete_elem(&uring_cat, &req);
    __u32 pid = bpf_get_current_pid_tgid() >> 32;
    if (is_self(pid)) return 0;
    __s32 res = BPF_CORE_READ(ctx, res);
    if (res > 0) {
        emit_fd_event(pid, -1, (__u64)res, category, 0, 0);
    }
    return 0;
}

// --- Memory-mapped page-cache read ---
// Fires for every page-cache insertion, one per folio (4096 << order bytes where the kernel reports the order): a fault on
// a mapping, readahead, a buffered read that misses the cache, and a folio allocated by a buffered write. Insertions
// made inside a traced read/write-family syscall are skipped, because that syscall's own event reports the bytes. What
// is left is page faults and readahead from user code, plus buffered io_uring I/O and MAP_SHARED write faults on
// disk-backed files, which are labelled mmap_read here. tmpfs inserts through another path and is not seen.
SEC("tracepoint/filemap/mm_filemap_add_to_page_cache")
int tp_mmap_read(struct trace_event_raw_mm_filemap_op_page_cache *ctx) {
    RETURN_IF_MEASURE_ENTRY();
    __u64 id = bpf_get_current_pid_tgid();
    __u32 pid = id >> 32;
    if (is_self(pid)) return 0;
    void *task = current_task_btf();
    struct active_call *call = task_storage_get(&active_fd, task, 0, 0);
    if (call && call->active) return 0; // inside a traced read/write-family syscall
    __u64 bytes = 4096;
    if (bpf_core_field_exists(ctx->order)) {
        __u8 order = BPF_CORE_READ(ctx, order);
        if (order < 20) bytes = 4096ULL << order;
    }
    emit_fd_event(pid, -1, bytes, CAT_MMAP_READ, 0, 0);
    return 0;
}

// --- Filesystem create, delete, rename ---
// Hooked on raw_syscalls/sys_enter and dispatched by syscall number, not on the per-syscall sys_enter_* tracepoints.
// Measured on Ubuntu 26.04, kernel 7.0 (scripts/linux/collector-verify.py): with sys_enter_openat/unlink/unlinkat/rename/
// renameat2 most calls of the test process never arrived (some runs got a few unlinkat, others none); with this one
// hook every call arrived in every later run. The cause was not isolated. Names come from the user pointer in the syscall
// arguments; a relative name stays relative, and the desktop then shows the event without a path.
#ifdef __TARGET_ARCH_x86
#define NR_WRITE 1
#define NR_PWRITE64 18
#define NR_CREAT 85
#define NR_UNLINK 87
#define NR_RENAME 82
#define NR_OPENAT 257
#define NR_UNLINKAT 263
#define NR_RENAMEAT 264
#define NR_RENAMEAT2 316
#else /* arm64 (asm-generic table): no legacy creat, unlink or rename */
#define NR_WRITE 64
#define NR_PWRITE64 68
#define NR_CREAT -1
#define NR_UNLINK -1
#define NR_RENAME -1
#define NR_OPENAT 56
#define NR_UNLINKAT 35
#define NR_RENAMEAT 38
#define NR_RENAMEAT2 276
#endif

SEC("tracepoint/raw_syscalls/sys_enter")
int tp_raw_enter_path(struct trace_event_raw_sys_enter *ctx) {
    long sc = ctx->id;
    // Kernel 7.0 sometimes skips sys_enter_write and sys_enter_pwrite64, so write and pwrite64 are also caught here.
    // One program for every syscall of the machine, not two: this tracepoint fires for all of them. (Dropping the write
    // case altogether failed the verifier: scripts/linux/collector-verify.py lost its write phases.)
    if (sc == NR_WRITE || sc == NR_PWRITE64) return enter_fd(ctx);
    if (sc != NR_OPENAT && sc != NR_CREAT && sc != NR_UNLINK && sc != NR_UNLINKAT &&
        sc != NR_RENAME && sc != NR_RENAMEAT && sc != NR_RENAMEAT2) return 0;
    RETURN_IF_MEASURE_ENTRY(); // after the filter: a syscall nobody traces never pays for the mode lookup
    __u32 pid = bpf_get_current_pid_tgid() >> 32;
    if (is_self(pid)) return 0;
    if (sc == NR_OPENAT) {
        if (ctx->args[2] & 0x40) emit_path_event(pid, (const char *)ctx->args[1], CAT_CREATE); // O_CREAT
    } else if (sc == NR_CREAT) {
        emit_path_event(pid, (const char *)ctx->args[0], CAT_CREATE);
    } else if (sc == NR_UNLINK) {
        emit_path_event(pid, (const char *)ctx->args[0], CAT_DELETE);
    } else if (sc == NR_UNLINKAT) {
        emit_path_event(pid, (const char *)ctx->args[1], CAT_DELETE);
    } else if (sc == NR_RENAME) {
        emit_path_event(pid, (const char *)ctx->args[1], CAT_RENAME); // the new name
    } else {
        emit_path_event(pid, (const char *)ctx->args[3], CAT_RENAME); // renameat, renameat2: the new name
    }
    return 0;
}
