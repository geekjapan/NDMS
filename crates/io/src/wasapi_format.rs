// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

const TICKS_PER_SECOND: u64 = 10_000_000;

pub(super) fn period_for_frames(frames: u32, rate: u32) -> i64 {
    ((u64::from(frames) * TICKS_PER_SECOND + u64::from(rate) / 2) / u64::from(rate)) as i64
}

pub(super) fn frames_for_period(period: i64, rate: u32) -> Option<u32> {
    let ticks = u64::try_from(period).ok()?;
    let frames = ticks
        .checked_mul(u64::from(rate))?
        .checked_add(TICKS_PER_SECOND / 2)?
        / TICKS_PER_SECOND;
    u32::try_from(frames).ok().filter(|&frames| frames != 0)
}

pub(super) fn pcm_i24(sample: f32) -> i32 {
    ((sample * 8_388_608.0) as i32).clamp(-8_388_608, 8_388_607)
}

pub(super) fn packed_i24(sample: f32) -> [u8; 3] {
    let [low, middle, high, _] = pcm_i24(sample).to_le_bytes();
    [low, middle, high]
}

pub(super) fn padded_i24(sample: f32) -> [u8; 4] {
    (pcm_i24(sample) << 8).to_le_bytes()
}

#[derive(Default)]
pub(super) struct PacketErrors(Option<Instant>);

impl PacketErrors {
    pub(super) fn expired(&mut self, now: Instant, deadline: Duration) -> bool {
        now.duration_since(*self.0.get_or_insert(now)) >= deadline
    }

    pub(super) fn recovered(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recurring_buffer_errors_only_invalidate_after_a_full_watchdog_interval() {
        let mut errors = PacketErrors::default();
        let start = Instant::now();
        let deadline = Duration::from_millis(500);
        let nearly = Duration::from_millis(499);

        assert!(!errors.expired(start, deadline));
        assert!(!errors.expired(start + nearly, deadline));
        errors.recovered();
        let restarted = start + deadline;
        assert!(!errors.expired(restarted, deadline));
        assert!(!errors.expired(restarted + nearly, deadline));
        assert!(errors.expired(restarted + deadline, deadline));
    }

    #[test]
    fn reports_exclusive_periods_in_frames_without_truncating_fractional_ticks() {
        assert_eq!(period_for_frames(128, 44_100), 29_025);
        assert_eq!(frames_for_period(29_025, 44_100), Some(128));
        assert_eq!(frames_for_period(100_000, 48_000), Some(480));
        assert_eq!(frames_for_period(-1, 48_000), None);
        assert_eq!(frames_for_period(i64::MAX, 48_000), None);
    }

    #[test]
    fn writes_signed_24_bit_pcm_in_the_negotiated_container() {
        assert_eq!(packed_i24(-1.0), [0, 0, 0x80]);
        assert_eq!(packed_i24(0.0), [0, 0, 0]);
        assert_eq!(packed_i24(1.0), [0xff, 0xff, 0x7f]);
        assert_eq!(padded_i24(-0.5), [0, 0, 0, 0xc0]);
        assert_eq!(padded_i24(1.0), [0, 0xff, 0xff, 0x7f]);
    }
}
