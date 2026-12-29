// SPDX-License-Identifier: AGPL-3.0-only
// Worker scheduling adapted from Nota's AudioThreadPool.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#include <CoreAudio/CoreAudio.h>
#include <dispatch/dispatch.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#include <os/workgroup.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>

typedef struct {
    os_workgroup_t group;
    uint32_t period;
    pthread_t thread;
    dispatch_semaphore_t request, complete;
    void (*render)(void *);
    void *job;
    int joined;
} Worker API_AVAILABLE(macos(11.0));

static uint32_t device_period(AudioDeviceID device) {
    AudioObjectPropertyAddress address = {
        kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal, 0
    };
    UInt32 frames = 0;
    UInt32 size = sizeof(frames);
    if (AudioObjectGetPropertyData(device, &address, 0, NULL, &size, &frames) != noErr ||
        size != sizeof(frames) || !frames) return 0;

    address.mSelector = kAudioDevicePropertyNominalSampleRate;
    Float64 rate = 0;
    size = sizeof(rate);
    if (AudioObjectGetPropertyData(device, &address, 0, NULL, &size, &rate) != noErr ||
        size != sizeof(rate) || !(rate > 0)) return 0;

    mach_timebase_info_data_t tb;
    if (mach_timebase_info(&tb) != KERN_SUCCESS || !tb.numer) return 0;
    double ticks = frames * 1e9 * tb.denom / (rate * tb.numer);
    return ticks >= 2 && ticks <= UINT32_MAX ? (uint32_t)ticks : 0;
}

API_AVAILABLE(macos(11.0))
static void *render_thread(void *arg) {
    Worker *worker = arg;
    uint32_t period = worker->period;
    thread_time_constraint_policy_data_t policy = {
        .period = period, .computation = period / 2, .constraint = period, .preemptible = 1,
    };
    mach_port_t thread = pthread_mach_thread_np(pthread_self());
    if (thread_policy_set(thread, THREAD_TIME_CONSTRAINT_POLICY, (thread_policy_t)&policy,
                          THREAD_TIME_CONSTRAINT_POLICY_COUNT) != KERN_SUCCESS) {
        dispatch_semaphore_signal(worker->complete);
        return NULL;
    }

    // The SDK requires the original thread, group and token at leave time.
    os_workgroup_join_token_s token;
    worker->joined = os_workgroup_join(worker->group, &token) == 0;
    dispatch_semaphore_signal(worker->complete);
    if (worker->joined) {
        for (;;) {
            dispatch_semaphore_wait(worker->request, DISPATCH_TIME_FOREVER);
            if (!worker->job) break;
            worker->render(worker->job);
            dispatch_semaphore_signal(worker->complete);
        }
        os_workgroup_leave(worker->group, &token);
    }
    thread_standard_policy_data_t standard = {0};
    thread_policy_set(thread, THREAD_STANDARD_POLICY, (thread_policy_t)&standard,
                      THREAD_STANDARD_POLICY_COUNT);
    return NULL;
}

API_AVAILABLE(macos(11.0))
static void release_worker(Worker *worker) {
    if (worker->request) dispatch_release(worker->request);
    if (worker->complete) dispatch_release(worker->complete);
    os_release(worker->group);
    free(worker);
}

API_AVAILABLE(macos(11.0))
Worker *ndms_au_attach(CFStringRef uid, void (*render)(void *)) {
    AudioObjectPropertyAddress address = {
        kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyScopeGlobal, 0
    };
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, sizeof(uid), &uid,
                                   &size, &device) != noErr ||
        size != sizeof(device) || device == kAudioObjectUnknown) return NULL;

    uint32_t period = device_period(device);
    if (!period) return NULL;
    address.mSelector = kAudioDevicePropertyIOThreadOSWorkgroup;
    os_workgroup_t group = NULL;
    size = sizeof(group);
    if (AudioObjectGetPropertyData(device, &address, 0, NULL, &size, &group) != noErr ||
        size != sizeof(group) || !group) return NULL;

    Worker *worker = calloc(1, sizeof(*worker));
    if (!worker) {
        os_release(group);
        return NULL;
    }
    worker->group = group;
    worker->period = period;
    worker->render = render;
    worker->request = dispatch_semaphore_create(0);
    worker->complete = dispatch_semaphore_create(0);
    if (worker->request && worker->complete &&
        pthread_create(&worker->thread, NULL, render_thread, worker) == 0) {
        dispatch_semaphore_wait(worker->complete, DISPATCH_TIME_FOREVER);
        if (worker->joined) return worker;
        pthread_join(worker->thread, NULL);
    }
    release_worker(worker);
    return NULL;
}

API_AVAILABLE(macos(11.0))
void ndms_au_render(Worker *worker, void *job) {
    worker->job = job;
    dispatch_semaphore_signal(worker->request);
    dispatch_semaphore_wait(worker->complete, DISPATCH_TIME_FOREVER);
}

API_AVAILABLE(macos(11.0))
void ndms_au_detach(Worker *worker) {
    worker->job = NULL;
    dispatch_semaphore_signal(worker->request);
    pthread_join(worker->thread, NULL);
    release_worker(worker);
}
