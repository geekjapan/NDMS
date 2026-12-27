// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

#ifndef NDMS_ASIO_FIXTURE_H
#define NDMS_ASIO_FIXTURE_H

#include <stdint.h>

#define NDMS_ASIO_FIXTURE_CLSID "{8D066640-7BD5-47E6-9B89-ED27A61BF1E3}"
#define NDMS_ASIO_FIXTURE_GUID {0x8d066640u, 0x7bd5, 0x47e6, {0x9b, 0x89, 0xed, 0x27, 0xa6, 0x1b, 0xf1, 0xe3}}

struct ndms_asio_fixture_stats {
    uint32_t live_drivers;
    uint32_t init_calls;
    uint32_t successful_inits;
    uint32_t creates;
    uint32_t starts;
    uint32_t stops;
    uint32_t disposals;
    uint32_t switches[2];
    uint32_t output_ready_calls;
    uint32_t reset_requests;
    uint32_t reset_acks;
    uint32_t input_mask;
    uint32_t output_mask;
    uint32_t running;
};

typedef int32_t (*ndms_asio_fixture_reset_fn)(void);
typedef void (*ndms_asio_fixture_fail_init_fn)(int32_t enabled);
typedef int32_t (*ndms_asio_fixture_request_reset_fn)(void);
typedef int32_t (*ndms_asio_fixture_request_rate_fn)(void);
typedef int32_t (*ndms_asio_fixture_snapshot_fn)(struct ndms_asio_fixture_stats *out);
typedef int32_t (*ndms_asio_fixture_read_output_fn)(int32_t channel, int32_t half, float *out, int32_t capacity);

#endif
