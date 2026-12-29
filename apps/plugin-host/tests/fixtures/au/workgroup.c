// SPDX-License-Identifier: AGPL-3.0-only
// Exercise the native scheduler on Linux with POSIX threads and synthetic device data.

#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define API_AVAILABLE(...)
enum {
    noErr = 0, kAudioObjectUnknown = 0, kAudioObjectSystemObject = 1,
    kAudioObjectPropertyScopeGlobal, kAudioHardwarePropertyTranslateUIDToDevice,
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyIOThreadOSWorkgroup,
    KERN_SUCCESS = 0, THREAD_TIME_CONSTRAINT_POLICY, THREAD_STANDARD_POLICY,
    THREAD_STANDARD_POLICY_COUNT, THREAD_TIME_CONSTRAINT_POLICY_COUNT,
    DISPATCH_TIME_FOREVER
};
typedef uint32_t UInt32, AudioDeviceID;
typedef double Float64;
typedef const char *CFStringRef;
typedef struct { UInt32 mSelector, scope, element; } AudioObjectPropertyAddress;
typedef struct { uint32_t numer, denom; } mach_timebase_info_data_t;
typedef pthread_t mach_port_t;
typedef int *thread_policy_t;
typedef struct { unsigned period, computation, constraint, preemptible; } thread_time_constraint_policy_data_t;
typedef struct { unsigned unused; } thread_standard_policy_data_t;
typedef pthread_t os_workgroup_join_token_s;
typedef const char *os_workgroup_t;
typedef sem_t *dispatch_semaphore_t;

static pthread_t control;
static os_workgroup_join_token_s *joined;
static const char *device;
static char events[128];
static unsigned used, semaphores;

static int on_control(void) { return pthread_equal(control, pthread_self()); }
static void record(char event) { events[used++] = event; }
static int scenario(const char *name) { return strcmp(device, name) == 0; }

static int AudioObjectGetPropertyData(UInt32 id, const AudioObjectPropertyAddress *addr,
                                      UInt32 bytes, const void *data, UInt32 *size, void *out) {
    assert(on_control() && addr->scope == kAudioObjectPropertyScopeGlobal && !addr->element);
    if (addr->mSelector == kAudioHardwarePropertyTranslateUIDToDevice) {
        assert(id == kAudioObjectSystemObject && bytes == sizeof(CFStringRef));
        device = *(CFStringRef const *)data;
        assert(*size == sizeof(AudioDeviceID));
        *(AudioDeviceID *)out = scenario("missing") ? kAudioObjectUnknown : 42;
        return scenario("uid-error");
    }
    assert(id == 42 && !bytes && !data);
    switch (addr->mSelector) {
    case kAudioDevicePropertyBufferFrameSize:
        assert(*size == sizeof(UInt32));
        *(UInt32 *)out = scenario("device-b") ? 256 : 128;
        if (scenario("bad-size")) *size = 1;
        return 0;
    case kAudioDevicePropertyNominalSampleRate:
        assert(*size == sizeof(Float64));
        *(Float64 *)out = scenario("no-rate") ? 0 : 48000;
        return 0;
    case kAudioDevicePropertyIOThreadOSWorkgroup:
        assert(*size == sizeof(os_workgroup_t));
        if (scenario("unsupported")) return -1;
        if (scenario("null-group")) return 0;
        *(os_workgroup_t *)out = device;
        record('A');
        return 0;
    default: abort();
    }
}

static int mach_timebase_info(mach_timebase_info_data_t *tb) {
    *tb = (mach_timebase_info_data_t){125, 3};
    return scenario("clock-error");
}

static mach_port_t pthread_mach_thread_np(pthread_t t) { return t; }
static int thread_policy_set(mach_port_t t, int kind, thread_policy_t raw, int count) {
    assert(!on_control() && pthread_equal(t, pthread_self()));
    if (kind == THREAD_TIME_CONSTRAINT_POLICY) {
        thread_time_constraint_policy_data_t *policy = (void *)raw;
        assert(count == THREAD_TIME_CONSTRAINT_POLICY_COUNT && policy->preemptible);
        assert(policy->period == (scenario("device-b") ? 128000u : 64000u));
        assert(policy->constraint == policy->period && policy->computation == policy->period / 2);
        record('P');
        return scenario("policy-error");
    }
    assert(kind == THREAD_STANDARD_POLICY && count == THREAD_STANDARD_POLICY_COUNT && !joined);
    record('S');
    return 0;
}

static int os_workgroup_join(os_workgroup_t group, os_workgroup_join_token_s *token) {
    assert(!on_control() && !joined && group == device);
    record('J');
    if (scenario("join-error")) return EINVAL;
    joined = token;
    *token = pthread_self();
    return 0;
}

static void os_workgroup_leave(os_workgroup_t group, os_workgroup_join_token_s *token) {
    assert(token == joined && group == device && pthread_equal(*token, pthread_self()));
    joined = NULL;
    record('L');
}

static void os_release(os_workgroup_t group) {
    assert(on_control() && group == device && !joined);
    record('R');
}

static dispatch_semaphore_t dispatch_semaphore_create(int value) {
    assert(on_control());
    if (semaphores && scenario("semaphore-error")) return NULL;
    sem_t *sem = malloc(sizeof(*sem));
    assert(sem && sem_init(sem, 0, value) == 0);
    semaphores++;
    return sem;
}

static void dispatch_release(dispatch_semaphore_t sem) {
    assert(on_control() && sem_destroy(sem) == 0);
    free(sem);
    semaphores--;
}

static void dispatch_semaphore_wait(dispatch_semaphore_t sem, int timeout) {
    assert(timeout == DISPATCH_TIME_FOREVER);
    while (sem_wait(sem) != 0) assert(errno == EINTR);
}

static void dispatch_semaphore_signal(dispatch_semaphore_t sem) { assert(sem_post(sem) == 0); }

#define calloc(n, size) (assert(on_control()), calloc(n, size))
#define malloc(size) (assert(on_control()), malloc(size))
#define free(ptr) (assert(on_control()), free(ptr))
#include "../../../src/au/workgroup.c"

static void render(void *job) {
    assert(joined && pthread_equal(*joined, pthread_self()) && !on_control());
    *(float *)job *= 2;
    record('D');
}

static void check(const char *uid, const char *expected) {
    used = 0;
    Worker *worker = ndms_au_attach(uid, render);
    if (worker) {
        float sample = 0.125f;
        ndms_au_render(worker, &sample);
        ndms_au_render(worker, &sample);
        assert(sample == 0.5f);
        ndms_au_detach(worker);
    }
    events[used] = 0;
    assert(!joined && !semaphores && strcmp(events, expected) == 0);
    printf("%s [%s]\n", uid, events);
}

int main(void) {
    control = pthread_self();
    check("device-a", "APJDDLSR");
    check("device-b", "APJDDLSR");
    check("uid-error", "");
    check("missing", "");
    check("bad-size", "");
    check("no-rate", "");
    check("clock-error", "");
    check("unsupported", "");
    check("null-group", "");
    check("semaphore-error", "AR");
    check("policy-error", "APR");
    check("join-error", "APJSR");
    check("device-a", "APJDDLSR");
}
