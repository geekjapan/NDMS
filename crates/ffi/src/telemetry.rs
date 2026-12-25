// SPDX-License-Identifier: AGPL-3.0-only
// ABI behavior follows Nota's pinned device telemetry mode.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::DeviceTelemetryMode;

use crate::{NotaEngine, NotaResult, access, change};

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_device_telemetry(
    handle: *mut NotaEngine,
    mode: i32,
) -> NotaResult {
    let mode = match mode {
        0 => DeviceTelemetryMode::OnDemand,
        1 => DeviceTelemetryMode::AlwaysOff,
        2 => DeviceTelemetryMode::AlwaysOn,
        _ => return NotaResult::InvalidArg,
    };
    change(handle, |engine| {
        engine.runtime.device_telemetry_policy().set_mode(mode);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_device_telemetry(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.runtime.device_telemetry_policy().mode() as i32
    })
}
