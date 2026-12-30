// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Controller lanes on a track's outgoing MIDI, from RenderMidiAndSynth.cpp at Nota ea4778c2.

use crate::{
    CONTROLLERS, MidiEvent, MidiEventKind, MidiTimeline,
    clip::{Controller, CurveSource},
};

/// Longest call Nota renders in one piece (`kMaxBlock` in RenderBlockLoop.cpp).
pub const MAX_SEGMENT_FRAMES: u64 = 16_384;

/// The last value of each controller on one track's outgoing MIDI.
#[derive(Clone)]
pub struct TrackLanes {
    sent: [Option<f32>; CONTROLLERS],
}

impl Default for TrackLanes {
    fn default() -> Self {
        Self {
            sent: [None; CONTROLLERS],
        }
    }
}

impl TrackLanes {
    /// Send every lane again, as after a seek or a stop.
    pub fn forget(&mut self) {
        self.sent.fill(None);
    }

    /// Forget controllers whose lanes are no longer on `track`.
    pub fn drop_removed(&mut self, timeline: &MidiTimeline, track: usize) {
        let Some(track) = timeline.tracks.get(track) else {
            return;
        };
        for (number, slot) in self.sent.iter_mut().enumerate() {
            if !track
                .controllers
                .iter()
                .any(|lane| usize::from(lane.number) == number)
            {
                *slot = None;
            }
        }
    }

    /// Put the lanes of a segment that starts at `beat` into its events, which are in time order.
    /// They follow the notes and the clip's own events there. Returns false if `events` is full.
    pub fn send(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        (frame_offset, beat): (u32, f64),
        events: &mut Vec<MidiEvent>,
    ) -> bool {
        let source = &timeline.tracks[track];
        let mut at = None;
        for lane in &source.controllers {
            let value = lane.lane_value(beat);
            let sent = &mut self.sent[usize::from(lane.number)];
            if *sent == Some(value) {
                continue;
            }
            if events.len() == events.capacity() {
                return false;
            }
            *sent = Some(value);
            let at = at.get_or_insert_with(|| {
                events.partition_point(|event| event.frame_offset <= frame_offset)
            });
            let event = lane.event(source.destination, CurveSource::Track, value);
            events.insert(
                *at,
                MidiEvent {
                    frame_offset,
                    ..event
                },
            );
            *at += 1;
        }
        true
    }

    /// Follow what else reached the wire, such as a wheel moved by hand over its lane.
    pub fn observe(&mut self, timeline: &MidiTimeline, track: usize, events: &[MidiEvent]) {
        let source = &timeline.tracks[track];
        if source.controllers.is_empty() {
            return;
        }
        for event in events {
            match event.kind.with_normalized_controller() {
                MidiEventKind::Controller {
                    controller, value, ..
                } => {
                    let same_channel = |lane: &&Controller| {
                        let own = lane.event(source.destination, CurveSource::Track, value);
                        lane.number == controller
                            && (own.role, own.channel) == (event.role, event.channel)
                    };
                    if source.controllers.iter().any(|lane| same_channel(&lane)) {
                        self.sent[usize::from(controller)] = Some(value);
                    }
                }
                MidiEventKind::AllNotesOff => self.sent = [None; CONTROLLERS],
                _ => {}
            }
        }
    }
}

/// The last value of each controller on each track's outgoing MIDI.
///
/// Nota reads a controller lane once per render segment, at its start, and sends the value only
/// when the controller does not already have it (RenderMidiAndSynth.cpp:714-745).
pub struct LaneOutput {
    tracks: Vec<TrackLanes>,
}

impl LaneOutput {
    pub fn new(tracks: usize) -> Self {
        Self {
            tracks: vec![TrackLanes::default(); tracks],
        }
    }

    /// Send every lane again, as after a seek or a stop.
    pub fn forget(&mut self) {
        for track in &mut self.tracks {
            track.forget();
        }
    }

    /// Forget controllers whose lanes are no longer on their tracks.
    pub fn drop_removed(&mut self, timeline: &MidiTimeline) {
        for (index, track) in self.tracks.iter_mut().enumerate() {
            track.drop_removed(timeline, index);
        }
    }

    /// Put the lanes of a segment that starts at `beat` into its events, which are in time order.
    /// They follow the notes and the clip's own events there. Returns false if `events` is full.
    pub fn send(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        at: (u32, f64),
        events: &mut Vec<MidiEvent>,
    ) -> bool {
        self.tracks[track].send(timeline, track, at, events)
    }

    /// Follow what else reached the wire, such as a wheel moved by hand over its lane.
    pub fn observe(&mut self, timeline: &MidiTimeline, track: usize, events: &[MidiEvent]) {
        self.tracks[track].observe(timeline, track, events);
    }
}

impl MidiTimeline {
    /// Whether controller lanes drive this track.
    pub fn has_lanes(&self, track: usize) -> bool {
        !self.tracks[track].controllers.is_empty()
    }

    /// Most lane events one track can send within this many frames of one segment, which only
    /// tempo changes and the length limit divide. `extra_lanes` reserves room for lanes added by
    /// a live preview swap.
    pub fn max_lane_events(&self, frames: u32, extra_lanes: usize) -> usize {
        let lanes = self
            .tracks
            .iter()
            .map(|track| track.controllers.len())
            .max()
            .unwrap_or(0)
            .saturating_add(extra_lanes);
        if lanes == 0 {
            return 0;
        }
        lanes.saturating_mul(self.calls_within(frames))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Point;

    fn lane(points: &[(f64, f32, f32)]) -> Controller {
        let points = points
            .iter()
            .map(|&(beat, value, shape)| Point { beat, value, shape });
        Controller {
            number: 64,
            channel: 0,
            points: points.collect(),
        }
    }

    // AutomationTypes.cpp:11-26. Every controller is interpolated, a pedal too, and the exact beat
    // of a step inside the lane still has the value before it.
    #[test]
    fn a_lane_is_read_like_the_pinned_build() {
        let ramp = lane(&[(1.0, 1.0, 0.0), (3.0, 0.0, 0.0)]);
        for (beat, value) in [(0.0, 1.0), (1.0, 1.0), (2.0, 0.5), (3.0, 0.0), (9.0, 0.0)] {
            assert_eq!(ramp.lane_value(beat), value, "{beat}");
        }
        let step = lane(&[
            (0.0, 0.25, 0.0),
            (1.0, 0.25, 0.0),
            (1.0, 0.75, 0.0),
            (2.0, 0.75, 0.0),
        ]);
        assert_eq!(step.lane_value(1.0), 0.25);
        assert_eq!(step.lane_value(1.0f64.next_up()), 0.75);
        let last = lane(&[(0.0, 0.25, 0.0), (1.0, 0.25, 0.0), (1.0, 0.75, 0.0)]);
        assert_eq!(last.lane_value(1.0), 0.75);
        let curve = lane(&[(0.0, 0.0, 0.5), (1.0, 1.0, 0.0)]);
        let expected = (-4.0f64 * 0.25).exp_m1() / (-4.0f64).exp_m1();
        assert_eq!(curve.lane_value(0.25), expected as f32);
    }
}
