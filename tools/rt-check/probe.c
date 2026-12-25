// SPDX-License-Identifier: AGPL-3.0-only

#include <fcntl.h>
#include <mach/mach_time.h>
#include <os/lock.h>
#include <poll.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/event.h>
#include <sys/select.h>
#include <time.h>
#include <unistd.h>

struct probe_counts {
    uint64_t waits;
    uint64_t file_operations;
    uint64_t allocations;
    uint64_t frees;
};

static _Atomic(pthread_t) traced_thread;
static struct probe_counts counts;

static int is_traced(void) {
    pthread_t thread = atomic_load_explicit(&traced_thread, memory_order_relaxed);
    return thread && thread == pthread_self();
}

void ndms_rt_probe_enter(void) {
    counts = (struct probe_counts){0};
    atomic_store_explicit(&traced_thread, pthread_self(), memory_order_relaxed);
}

void ndms_rt_probe_leave(struct probe_counts *result) {
    atomic_store_explicit(&traced_thread, NULL, memory_order_relaxed);
    *result = counts;
}

#define INTERPOSE(replacement, original)                                    \
    __attribute__((used, section("__DATA,__interpose")))                     \
    static const struct { const void *replacement; const void *original; } \
        bind_##original = { (const void *)&replacement, (const void *)&original };

#define COUNTED(type, fn, field, parameters, arguments)  \
    static type probe_##fn parameters {                  \
        if (is_traced()) counts.field++;                 \
        return fn arguments;                             \
    }                                                     \
    INTERPOSE(probe_##fn, fn)

COUNTED(int, pthread_mutex_lock, waits, (pthread_mutex_t *mutex), (mutex))
COUNTED(int, pthread_cond_wait, waits,
        (pthread_cond_t *cond, pthread_mutex_t *mutex), (cond, mutex))
COUNTED(int, pthread_cond_timedwait, waits,
        (pthread_cond_t *cond, pthread_mutex_t *mutex, const struct timespec *until),
        (cond, mutex, until))
COUNTED(int, nanosleep, waits,
        (const struct timespec *time, struct timespec *remaining), (time, remaining))
COUNTED(kern_return_t, mach_wait_until, waits, (uint64_t until), (until))
COUNTED(int, poll, waits, (struct pollfd *fds, nfds_t count, int timeout),
        (fds, count, timeout))
COUNTED(int, select, waits,
        (int maxfd, fd_set *readable, fd_set *writable, fd_set *errors, struct timeval *timeout),
        (maxfd, readable, writable, errors, timeout))
COUNTED(int, kevent, waits,
        (int queue, const struct kevent *changes, int nchanges, struct kevent *events,
         int nevents, const struct timespec *timeout),
        (queue, changes, nchanges, events, nevents, timeout))

static void probe_os_unfair_lock_lock(os_unfair_lock_t lock) {
    if (is_traced()) counts.waits++;
    os_unfair_lock_lock(lock);
}
INTERPOSE(probe_os_unfair_lock_lock, os_unfair_lock_lock)

COUNTED(int, close, file_operations, (int fd), (fd))
COUNTED(ssize_t, read, file_operations, (int fd, void *buffer, size_t length),
        (fd, buffer, length))
COUNTED(ssize_t, write, file_operations, (int fd, const void *buffer, size_t length),
        (fd, buffer, length))
COUNTED(ssize_t, pread, file_operations, (int fd, void *buffer, size_t length, off_t offset),
        (fd, buffer, length, offset))
COUNTED(ssize_t, pwrite, file_operations, (int fd, const void *buffer, size_t length, off_t offset),
        (fd, buffer, length, offset))

static int probe_open(const char *path, int flags, ...) {
    if (is_traced()) counts.file_operations++;
    if (flags & O_CREAT) {
        va_list args;
        va_start(args, flags);
        const int mode = va_arg(args, int);
        va_end(args);
        return open(path, flags, mode);
    }
    return open(path, flags);
}
INTERPOSE(probe_open, open)

static int probe_openat(int directory, const char *path, int flags, ...) {
    if (is_traced()) counts.file_operations++;
    if (flags & O_CREAT) {
        va_list args;
        va_start(args, flags);
        const int mode = va_arg(args, int);
        va_end(args);
        return openat(directory, path, flags, mode);
    }
    return openat(directory, path, flags);
}
INTERPOSE(probe_openat, openat)

#ifdef NDMS_RT_ALLOCATOR
COUNTED(void *, malloc, allocations, (size_t size), (size))
COUNTED(void *, calloc, allocations, (size_t n, size_t size), (n, size))
COUNTED(void *, aligned_alloc, allocations, (size_t align, size_t size), (align, size))
COUNTED(int, posix_memalign, allocations, (void **out, size_t align, size_t size), (out, align, size))

static void *probe_realloc(void *pointer, size_t size) {
    if (is_traced()) {
        counts.allocations++;
        if (pointer) counts.frees++;
    }
    return realloc(pointer, size);
}
INTERPOSE(probe_realloc, realloc)

static void probe_free(void *pointer) {
    if (pointer && is_traced()) counts.frees++;
    free(pointer);
}
INTERPOSE(probe_free, free)

#endif
