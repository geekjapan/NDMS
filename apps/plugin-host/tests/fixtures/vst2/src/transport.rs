// SPDX-License-Identifier: AGPL-3.0-only

use super::{AEffect, FRAMES, HostCallbackProc, HostOp, ptr, slice};
use vst::api::{TimeInfo, TimeInfoFlags};

pub(super) fn render(host: HostCallbackProc, effect: *mut AEffect, outputs: *mut *mut f32) {
    let time = host(
        effect,
        HostOp::GetTime as i32,
        0,
        (TimeInfoFlags::PPQ_POS_VALID
            | TimeInfoFlags::TEMPO_VALID
            | TimeInfoFlags::BARS_VALID
            | TimeInfoFlags::CYCLE_POS_VALID
            | TimeInfoFlags::TIME_SIG_VALID)
            .bits() as isize,
        ptr::null_mut(),
        0.0,
    ) as *const TimeInfo;
    let time = unsafe { time.as_ref() };
    let can_send_time = host(
        effect,
        HostOp::CanDo as i32,
        0,
        0,
        c"sendVstTimeInfo".as_ptr().cast_mut().cast(),
        0.0,
    ) == 1;
    let report = time.map_or([[f32::NAN; 2]; 6], |time| {
        [
            [time.sample_pos as f32, time.sample_rate as f32],
            [time.ppq_pos as f32, time.tempo as f32],
            [time.bar_start_pos as f32, time.flags as f32],
            [time.cycle_start_pos as f32, time.cycle_end_pos as f32],
            [
                time.time_sig_numerator as f32,
                time.time_sig_denominator as f32,
            ],
            [FRAMES as f32, f32::from(!can_send_time)],
        ]
    });
    for channel in 0..2 {
        let target = unsafe { slice::from_raw_parts_mut(*outputs.add(channel), FRAMES as usize) };
        target.fill(0.0);
        for (sample, frame) in target.iter_mut().zip(report) {
            // Keep the clock report inside the mixer's audio range, without rounding.
            *sample = frame[channel] / 1_048_576.0;
        }
    }
}
