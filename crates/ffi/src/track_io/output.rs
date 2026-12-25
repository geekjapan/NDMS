// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{CHANNELS, copy_text, read_array, valid_pick};
use crate::{NotaEngine, NotaResult, access, change};
use std::{ffi::c_char, ptr};

#[derive(Clone, Copy)]
struct Pick(usize, usize);

impl Pick {
    fn fit(self, channels: usize) -> Option<Self> {
        (self.0 < channels).then(|| Self(self.0, self.1.min(channels - self.0)))
    }

    fn overlap(self, other: Self) -> bool {
        self.0 < other.0 + other.1 && other.0 < self.0 + self.1
    }
}

pub(super) struct Device {
    channels: usize,
    main: Pick,
    cue: Option<Pick>,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            channels: 0,
            main: Pick(0, 2),
            cue: None,
        }
    }
}

impl Device {
    fn resolve(&self, channels: usize) -> (Option<Pick>, Option<Pick>, i32) {
        if channels == 0 {
            return (None, None, if self.cue.is_some() { 2 } else { 0 });
        }
        let main = self.main.fit(channels);
        let mut state = i32::from(main.is_none());
        let main = main.unwrap_or(Pick(0, channels.min(2)));
        let cue = self
            .cue
            .and_then(|cue| cue.fit(channels))
            .filter(|cue| !cue.overlap(main));
        if self.cue.is_some() && cue.is_none() {
            state |= 2;
        }
        (Some(main), cue, state)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_output_channel_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.track_io.output.channels as i32
    })
}

/// # Safety
/// A non-null output buffer with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_output_channel_name(
    handle: *const NotaEngine,
    index: i32,
    out: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let name = if (0..engine.track_io.output.channels as i32).contains(&index) {
            format!("Test {}", index + 1)
        } else {
            String::new()
        };
        unsafe { copy_text(&name, out, capacity) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_output_routing(
    handle: *mut NotaEngine,
    main_first: i32,
    main_width: i32,
    cue_first: i32,
    cue_width: i32,
) -> NotaResult {
    let main = Pick(main_first as usize, main_width as usize);
    let cue = (cue_first >= 0).then_some(Pick(cue_first as usize, cue_width as usize));
    if !valid_pick(main.0, main.1)
        || cue.is_some_and(|cue| !valid_pick(cue.0, cue.1) || cue.overlap(main))
    {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.track_io.output.main = main;
        engine.track_io.output.cue = cue;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_output_routing_state(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        let output = &engine.track_io.output;
        output.resolve(output.channels).2
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_test_output_device(handle: *mut NotaEngine, channels: i32) {
    access(handle, (), (), |engine| {
        engine.track_io.output.channels = channels.clamp(0, CHANNELS as i32) as usize;
    });
}

/// # Safety
/// Main/cue inputs must each contain frames interleaved stereo samples, and the output must
/// hold frames × device_channels samples without overlapping the input buffers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_scatter_test(
    handle: *const NotaEngine,
    main: *const f32,
    cue: *const f32,
    out: *mut f32,
    channels: i32,
    frames: i32,
) -> i32 {
    const MAX_FRAMES: usize = 1_048_576;
    if !(1..=CHANNELS as i32).contains(&channels)
        || out.is_null()
        || !out.is_aligned()
        || frames <= 0
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(main) = (unsafe { read_array(main.cast::<[f32; 2]>(), frames, MAX_FRAMES) })
        else {
            return 0;
        };
        let cue = if cue.is_null() {
            None
        } else {
            let Some(cue) = (unsafe { read_array(cue.cast::<[f32; 2]>(), frames, MAX_FRAMES) })
            else {
                return 0;
            };
            Some(cue)
        };
        let channels = channels as usize;
        let (main_pick, cue_pick, state) = engine.track_io.output.resolve(channels);
        for (index, &frame) in main.iter().enumerate() {
            let mut target = [0.0_f32; CHANNELS];
            let mut place = |[left, right]: [f32; 2], pick: Pick| {
                if pick.1 == 2 {
                    target[pick.0] = left;
                    target[pick.0 + 1] = right;
                } else {
                    target[pick.0] = 0.5 * (left + right);
                }
            };
            if let Some(pick) = main_pick {
                place(frame, pick);
            }
            if let (Some(cue), Some(pick)) = (cue, cue_pick) {
                place(cue[index], pick);
            }
            unsafe {
                ptr::copy_nonoverlapping(target.as_ptr(), out.add(index * channels), channels)
            };
        }
        state
    })
}
