// SPDX-License-Identifier: AGPL-3.0-only
// Worker scheduling adapted from Nota's AudioThreadPool.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#include <mach/mach.h>
#include <mach/thread_policy.h>
#include <os/availability.h>
#include <os/workgroup.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>

static void restore_policy(void) {
    thread_standard_policy_data_t policy = {0};
    thread_policy_set(pthread_mach_thread_np(pthread_self()), THREAD_STANDARD_POLICY,
                      (thread_policy_t)&policy, THREAD_STANDARD_POLICY_COUNT);
}

// Rust checks availability before requesting a group. Use the SDK's opaque token
// and keep its address stable until the same worker leaves.
API_AVAILABLE(macos(11.0))
void *ndms_workgroup_join(os_workgroup_t group, uint32_t period) {
    os_workgroup_join_token_s *token = calloc(1, sizeof(*token));
    if (!token) return NULL;
    thread_time_constraint_policy_data_t policy = {
        .period = period, .computation = period / 2, .constraint = period, .preemptible = 1,
    };
    if (thread_policy_set(pthread_mach_thread_np(pthread_self()), THREAD_TIME_CONSTRAINT_POLICY,
                          (thread_policy_t)&policy, THREAD_TIME_CONSTRAINT_POLICY_COUNT) != KERN_SUCCESS) {
        free(token);
        return NULL;
    }
    if (os_workgroup_join(group, token) != 0) {
        restore_policy();
        free(token);
        return NULL;
    }
    return token;
}

API_AVAILABLE(macos(11.0))
void ndms_workgroup_leave(os_workgroup_t group, void *token) {
    os_workgroup_leave(group, token);
    restore_policy();
    free(token);
}

API_AVAILABLE(macos(11.0))
void ndms_workgroup_release(os_workgroup_t group) {
    os_release(group);
}
