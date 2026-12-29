// SPDX-License-Identifier: AGPL-3.0-only

pub use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, PedalRoutes};

use std::sync::{
    Arc,
    atomic::{
        AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use std::time::{Duration, Instant};

use crate::{LiveMidiEvent, Renderer, TrackSource, rack::TrackInstrument};

/// Live input provenance accompanying rendered MIDI output.
#[derive(Clone, Copy, Default)]
pub struct ExternalMidiLive<'a> {
    pub pending: &'a [LiveMidiEvent],
    pub replayed_notes: &'a [LiveMidiEvent],
}

/// A destination prepared by the audio host. Called from the audio thread.
pub trait ExternalMidiOutput: Send {
    fn submit(&mut self, events: &[MidiEvent], sample_rate: f64);
    fn flush(&mut self);

    fn flush_at_loop_boundary(&mut self) {
        self.flush();
    }

    fn submit_at(
        &mut self,
        events: &[MidiEvent],
        sample_rate: f64,
        _start_frame: u64,
        _live: ExternalMidiLive<'_>,
    ) {
        self.submit(events, sample_rate);
    }

    /// Identity of the same output route for as long as this producer owns it.
    fn route_identity(&self) -> Option<*const ()> {
        None
    }

    fn preserve_live_edges(&self) -> bool {
        false
    }

    /// Whether this output tracks physical releases for overlapping source voices.
    fn manages_note_releases(&self) -> bool {
        false
    }

    fn suppress_note_replays(&self) -> bool {
        false
    }
}

/// Monotonic render time across transport seeks and loop wraps.
pub struct ExternalMidiClock {
    origin: Instant,
    latency_ns: AtomicU64,
    wall_span_ns: AtomicU64,
    wall_next_ns: AtomicU64,
    wall_ready_ns: AtomicU64,
    next_ns: AtomicU64,
    span_ns: AtomicU64,
    span_frame: AtomicU64,
    span_carry: AtomicU64,
    rate_bits: AtomicU64,
    next_carry: AtomicU64,
}

impl Default for ExternalMidiClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            latency_ns: AtomicU64::new(0),
            wall_span_ns: AtomicU64::new(0),
            wall_next_ns: AtomicU64::new(0),
            wall_ready_ns: AtomicU64::new(0),
            next_ns: AtomicU64::new(0),
            span_ns: AtomicU64::new(0),
            span_frame: AtomicU64::new(0),
            span_carry: AtomicU64::new(0),
            rate_bits: AtomicU64::new(0),
            next_carry: AtomicU64::new(0),
        }
    }
}

impl ExternalMidiClock {
    /// How long after its render a block is heard. MIDI is sent that much later, so an external
    /// synth sounds together with the song (RenderBlockLoop.cpp 138-147).
    pub fn set_output_latency(&self, latency: Duration) {
        let nanos = u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX);
        self.latency_ns.store(nanos, Relaxed);
    }

    pub(crate) fn begin_span(&self, start: u64, frames: usize, rate: f64, realtime: bool) {
        let carry = if self.rate_bits.load(Relaxed) == rate.to_bits() {
            self.next_carry.load(Relaxed)
        } else {
            0
        };
        let (nanos, next_carry) = frame_time(frames as u64, rate, carry);
        let ns = self.now();
        self.span_ns.store(ns, Relaxed);
        if realtime {
            let wall = (self.origin.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64)
                .saturating_add(self.latency_ns.load(Relaxed))
                .max(self.wall_next_ns.load(Relaxed));
            self.wall_span_ns.store(wall, Relaxed);
            self.wall_next_ns.store(wall.saturating_add(nanos), Relaxed);
        }
        self.span_frame.store(start, Relaxed);
        self.span_carry.store(carry, Relaxed);
        self.rate_bits.store(rate.to_bits(), Relaxed);
        self.next_carry.store(next_carry, Relaxed);
        self.next_ns.store(ns.saturating_add(nanos), Relaxed);
    }

    pub fn due(&self, frame: u64, rate: impl Into<f64>) -> u64 {
        let offset = frame.saturating_sub(self.span_frame.load(Relaxed));
        let (nanos, _) = frame_time(offset, rate.into(), self.span_carry.load(Relaxed));
        self.span_ns.load(Relaxed).saturating_add(nanos)
    }

    /// Host deadline shared by all tracks in a realtime render span.
    pub fn wall_due(&self, frame: u64, rate: impl Into<f64>) -> Instant {
        let rate = rate.into();
        let offset = frame.saturating_sub(self.span_frame.load(Relaxed));
        // Whole-rate device deadlines use the span's wall time as their origin.
        let carry = if rate == f64::from(rate as u32) {
            0
        } else {
            self.span_carry.load(Relaxed)
        };
        let (nanos, _) = frame_time(offset, rate, carry);
        self.origin + Duration::from_nanos(self.wall_span_ns.load(Relaxed).saturating_add(nanos))
    }

    /// Event delay for an output without a shared render clock.
    pub fn event_delay(frame_offset: u32, rate: f64) -> Duration {
        Duration::from_nanos(frame_time(u64::from(frame_offset), rate, 0).0)
    }

    /// Deadline just past the current realtime render span.
    pub fn wall_boundary(&self) -> Instant {
        self.origin + Duration::from_nanos(self.wall_next_ns.load(Relaxed))
    }

    pub(crate) fn finish_realtime_span(&self) {
        self.wall_ready_ns
            .store(self.wall_next_ns.load(Relaxed), Release);
    }

    /// Deadlines before this point belong to spans whose tracks have all submitted MIDI.
    pub fn wall_ready_through(&self) -> Instant {
        self.origin + Duration::from_nanos(self.wall_ready_ns.load(Acquire))
    }

    pub fn now(&self) -> u64 {
        self.next_ns.load(Relaxed)
    }
}

fn frame_time(frames: u64, rate: f64, carry: u64) -> (u64, u64) {
    let mut scale = u128::from(frames) * 1_000_000_000;
    let whole = rate as u32;
    let divisor = if whole != 0 && rate == f64::from(whole) {
        u64::from(whole)
    } else if rate > 0.0 && rate <= f64::from(u32::MAX) {
        // Use the exact binary64 ratio so one nanosecond cannot slip at a span split.
        let bits = rate.to_bits();
        let exponent = (bits >> 52) as u32;
        let significand = bits & ((1 << 52) - 1) | (u64::from(exponent != 0) << 52);
        let trailing = significand.trailing_zeros();
        let shift = 1075 - exponent.max(1) - trailing;
        scale = scale.saturating_mul(1_u128.checked_shl(shift).unwrap_or(u128::MAX));
        significand >> trailing
    } else {
        return (0, 0);
    };
    let scale = scale.saturating_add(u128::from(carry));
    if let Ok(scale) = u64::try_from(scale) {
        return (scale / divisor, scale % divisor);
    }
    let divisor = u128::from(divisor);
    (
        (scale / divisor).min(u128::from(u64::MAX)) as u64,
        (scale % divisor) as u64,
    )
}

impl Renderer {
    /// Share one render timebase with the connected MIDI output.
    pub fn bind_external_midi_clock(&mut self, clock: Arc<ExternalMidiClock>, realtime: bool) {
        let realtime = realtime
            || self
                .external_midi_clock
                .as_ref()
                .is_some_and(|(old, realtime)| *realtime && Arc::ptr_eq(old, &clock));
        self.external_midi_clock = Some((clock, realtime));
    }

    /// Connect an external MIDI transport to a prepared track before graph publication.
    pub fn connect_external_midi(
        &mut self,
        track: usize,
        output: Box<dyn ExternalMidiOutput>,
    ) -> bool {
        if !self.mixer.track_audible(track) {
            return false;
        }
        let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(track) else {
            return false;
        };
        let TrackInstrument::ExternalMidi(destination) = &mut source.instrument else {
            return false;
        };
        *destination = Some(output);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_deadlines_match_across_callback_partitions() {
        for (rate, frames, expected) in [
            (48_000.0, 96_000, 2_000_000_000),
            (48_000.5, 96_001, 2_000_000_000),
            (0.5, 4, 8_000_000_000),
        ] {
            let single = ExternalMidiClock::default();
            single.begin_span(0, frames + 1, rate, false);
            let split = ExternalMidiClock::default();
            split.begin_span(42, 1, rate, false);
            split.begin_span(0, frames, rate, false);
            assert_eq!(split.due(frames as u64 - 1, rate), expected);
            assert_eq!(
                split.due(frames as u64 - 1, rate),
                single.due(frames as u64, rate)
            );
            assert_eq!(split.now(), single.now());
        }
    }

    /// RenderBlockLoop.cpp 138-147: a block's first frame is heard now plus the output latency.
    #[test]
    fn f1302_realtime_deadlines_wait_for_the_output_latency() {
        let latency = Duration::from_secs(60);
        let clock = ExternalMidiClock::default();
        clock.set_output_latency(latency);
        let before = Instant::now();
        clock.begin_span(96, 48, 48_000.0, true);
        let after = Instant::now();
        let first = clock.wall_due(96, 48_000);
        assert!((before + latency..=after + latency).contains(&first));
        assert_eq!(
            clock.wall_due(120, 48_000),
            first + Duration::from_micros(500)
        );
        assert_eq!(clock.wall_boundary(), first + Duration::from_millis(1));
        clock.finish_realtime_span();
        assert_eq!(clock.wall_ready_through(), clock.wall_boundary());

        // The next block follows on without counting the latency again.
        clock.begin_span(144, 48, 48_000.0, true);
        assert!(clock.wall_due(144, 48_000) < after + latency + Duration::from_secs(5));
    }

    #[test]
    fn fractional_realtime_deadline_keeps_the_same_span_end() {
        let clock = ExternalMidiClock::default();
        clock.begin_span(42, 1, 48_000.5, true);
        clock.begin_span(0, 96_000, 48_000.5, true);
        let span_end = clock.wall_boundary();
        assert_eq!(clock.wall_due(96_000, 48_000.5), span_end);
        assert_eq!(
            span_end.duration_since(clock.wall_due(0, 48_000.5)),
            Duration::from_nanos(1_999_979_167)
        );
        clock.finish_realtime_span();
        assert_eq!(clock.wall_ready_through(), span_end);
    }

    #[test]
    fn realtime_deadlines_advance_across_fast_spans_even_when_the_playhead_wraps() {
        let clock = ExternalMidiClock::default();
        clock.begin_span(0, 48_000 * 60, 48_000.0, false);
        let before = Instant::now();
        clock.begin_span(256, 256, 48_000.0, true);
        let start = clock.wall_due(256, 48_000);
        let late = clock.wall_due(500, 48_000);
        assert!(start.duration_since(before) < Duration::from_secs(5));
        clock.begin_span(0, 256, 48_000.0, true);
        let next = clock.wall_due(0, 48_000);
        assert!(next > late);
        assert!(next.duration_since(start) >= Duration::from_nanos(5_333_333));
    }
}
