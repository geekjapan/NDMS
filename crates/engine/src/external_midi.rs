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
    fn submit(&mut self, events: &[MidiEvent], sample_rate: u32);
    fn flush(&mut self);

    fn flush_at_loop_boundary(&mut self) {
        self.flush();
    }

    fn submit_at(
        &mut self,
        events: &[MidiEvent],
        sample_rate: u32,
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
    wall_span_ns: AtomicU64,
    wall_next_ns: AtomicU64,
    wall_ready_ns: AtomicU64,
    next_ns: AtomicU64,
    span_ns: AtomicU64,
    span_frame: AtomicU64,
    span_carry: AtomicU64,
    timing: AtomicU64,
}

impl Default for ExternalMidiClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            wall_span_ns: AtomicU64::new(0),
            wall_next_ns: AtomicU64::new(0),
            wall_ready_ns: AtomicU64::new(0),
            next_ns: AtomicU64::new(0),
            span_ns: AtomicU64::new(0),
            span_frame: AtomicU64::new(0),
            span_carry: AtomicU64::new(0),
            timing: AtomicU64::new(0),
        }
    }
}

impl ExternalMidiClock {
    pub(crate) fn begin_span(&self, start: u64, frames: usize, rate: u32, realtime: bool) {
        let timing = self.timing.load(Relaxed);
        let carry = if (timing >> 32) as u32 == rate {
            timing as u32
        } else {
            0
        };
        let scale = frames as u128 * 1_000_000_000 + u128::from(carry);
        let nanos = (scale / u128::from(rate)).min(u128::from(u64::MAX)) as u64;
        let ns = self.now();
        let rate64 = u128::from(rate);
        self.span_ns.store(ns, Relaxed);
        if realtime {
            let wall = (self.origin.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64)
                .max(self.wall_next_ns.load(Relaxed));
            self.wall_span_ns.store(wall, Relaxed);
            self.wall_next_ns.store(wall.saturating_add(nanos), Relaxed);
        }
        self.span_frame.store(start, Relaxed);
        self.span_carry.store(u64::from(carry), Relaxed);
        self.timing
            .store(u64::from(rate) << 32 | (scale % rate64) as u64, Relaxed);
        self.next_ns.store(ns.saturating_add(nanos), Relaxed);
    }

    pub fn due(&self, frame: u64, rate: u32) -> u64 {
        let offset = frame.saturating_sub(self.span_frame.load(Relaxed));
        self.span_ns.load(Relaxed).saturating_add(
            offset
                .saturating_mul(1_000_000_000)
                .saturating_add(self.span_carry.load(Relaxed))
                / u64::from(rate),
        )
    }

    /// Host deadline shared by all tracks in a realtime render span.
    pub fn wall_due(&self, frame: u64, rate: u32) -> Instant {
        let offset = frame.saturating_sub(self.span_frame.load(Relaxed));
        let ns = offset.saturating_mul(1_000_000_000) / u64::from(rate);
        self.origin + Duration::from_nanos(self.wall_span_ns.load(Relaxed).saturating_add(ns))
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
    fn realtime_deadlines_advance_across_fast_spans_even_when_the_playhead_wraps() {
        let clock = ExternalMidiClock::default();
        clock.begin_span(0, 48_000 * 60, 48_000, false);
        let before = Instant::now();
        clock.begin_span(256, 256, 48_000, true);
        let start = clock.wall_due(256, 48_000);
        let late = clock.wall_due(500, 48_000);
        assert!(start.duration_since(before) < Duration::from_secs(5));
        clock.begin_span(0, 256, 48_000, true);
        let next = clock.wall_due(0, 48_000);
        assert!(next > late);
        assert!(next.duration_since(start) >= Duration::from_nanos(5_333_333));
    }
}
