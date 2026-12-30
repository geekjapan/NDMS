// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Scene requests and follow rules derived from Nota ea4778c2.

mod reconcile;
pub(crate) use reconcile::EditIndex;
pub use reconcile::Handover;

use ndms_transport::TempoMap;

use crate::articulation;
use crate::clip::{Clock, Placement, Sink};
use crate::{
    MAX_BLOCK_EVENTS, MidiError, MidiEvent, MidiTimeline, Scheduled, SlotContent, Track, TrackKind,
};

#[derive(Clone, Copy)]
pub(crate) struct SlotRules {
    pub quant: f64,
    pub launch_mode: SlotMode,
    pub legato: bool,
    pub velocity_amount: f32,
    pub follow_a: u8,
    pub follow_b: u8,
    pub weight_a: u32,
    pub weight_b: u32,
    pub follow_beats: f64,
    pub jump: usize,
    pub bypass: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotMode {
    Trigger = 0,
    Gate = 1,
    Toggle = 2,
    Repeat = 3,
}

#[derive(Clone, Copy)]
enum Source {
    Arrangement,
    Silence,
    Slot {
        index: usize,
        start: f64,
        launched: f64,
        follow: FollowClock,
        gain: f32,
    },
}

#[derive(Clone, Copy)]
struct FollowClock {
    start: f64,
    base: f64,
}

impl FollowClock {
    fn new(beat: f64) -> Self {
        Self {
            start: beat,
            base: 0.0,
        }
    }

    /// Count the cycles that passed while the follow action was bypassed.
    fn resume(&mut self, before: SlotRules, after: &crate::Slot, beat: f64) {
        if before.bypass && !after.rules.bypass {
            let interval = follow_length(after);
            let elapsed = (beat - self.start).max(0.);
            self.base = (elapsed / interval).floor() * interval;
        }
    }

    fn due(self, slot: &crate::Slot, enabled: bool) -> f64 {
        let rules = slot.rules;
        if enabled && !rules.bypass && (rules.follow_a != 0 || rules.follow_b != 0) {
            self.start + self.base + follow_length(slot)
        } else {
            f64::INFINITY
        }
    }
}

#[derive(Clone, Copy)]
enum Reset {
    Return,
    Seek,
}

#[derive(Clone, Copy)]
struct Launch {
    scene: usize,
    beat: f64,
}

/// The next row, in song beats that a loop, a seek and a new tempo leave alone.
#[derive(Clone, Copy)]
struct SceneFollow {
    scene: usize,
    /// Where the playing row's time runs out.
    due: f64,
    /// The next row is queued one launch quantum before that (EngineSessionScenes.cpp 421-427).
    queue: f64,
}

impl Launch {
    /// `self.beat` is the position that this row's time counts from.
    fn follow(self, timeline: &MidiTimeline) -> Option<SceneFollow> {
        let interval = timeline.scenes[self.scene]
            .follow
            .filter(|_| timeline.follow)?;
        let due = self.beat + interval;
        Some(SceneFollow {
            scene: (self.scene + 1) % timeline.scenes.len(),
            due,
            queue: due - timeline.quant.clamp(0.0, interval),
        })
    }
}

#[derive(Clone, Copy)]
struct SceneBoundary {
    /// Where the row's tempo and signature apply.
    launch: Launch,
    /// Where the row's follow time counts from.
    follow_from: f64,
    quantum: f64,
    apply_clock: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunchOrigin {
    Scene,
    Slot,
    Recording,
}

#[derive(Clone, Copy)]
struct TrackLaunch {
    timing: Launch,
    quantum: f64,
    origin: LaunchOrigin,
    committed: bool,
    slot: Option<usize>,
    gain: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotChange {
    pub track: usize,
    pub scene: usize,
    pub frame_offset: u32,
    pub started: bool,
}

/// Source phase and gain at the instant a slot launch is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotCapture {
    phase_bits: u64,
    gain_bits: u32,
}

impl SlotCapture {
    pub fn new(phase: f64, gain: f32) -> Self {
        Self {
            phase_bits: phase.to_bits(),
            gain_bits: gain.to_bits(),
        }
    }

    pub fn phase(self) -> f64 {
        f64::from_bits(self.phase_bits)
    }

    pub fn gain(self) -> f32 {
        f32::from_bits(self.gain_bits)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionAudioSource {
    Arrangement,
    Silence,
    Slot {
        scene: usize,
        local_frame: u64,
        local_beat: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionAudioSegment {
    pub frame_offset: u32,
    pub frames: u32,
    pub track: usize,
    pub source: SessionAudioSource,
}

/// Dynamic Session signature. A persisted signature lane still leads playback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionMeter {
    pub numerator: u8,
    pub denominator: u8,
}

/// One-shot UI receipt of the scene settings issued to the transport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneClockChange {
    pub scene: usize,
    pub bpm: Option<f64>,
    pub meter: Option<SessionMeter>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionClock {
    pub frame_offset: u32,
    pub beat: f64,
    pub bpm: f64,
    pub meter: Option<SessionMeter>,
}

#[derive(Clone, Copy)]
struct Repetition {
    scene: usize,
    slot: usize,
    beat: f64,
    quantum: f64,
    gain: f32,
}

/// Room for a render call at each frame of an engine block.
const MAX_CALLS: usize = 257;

/// Owns the playhead, queued requests and fixed-capacity event scratch.
/// Create a fresh player whenever a different prepared timeline is installed.
pub struct MidiPlayer {
    timeline_identity: u64,
    tempo: TempoMap,
    sample_rate: f64,
    scene_count: usize,
    quant: f64,
    audio_enabled: bool,
    arrangement_running: bool,
    sources: Vec<Source>,
    launches: Vec<Option<TrackLaunch>>,
    launch_revision: u64,
    repeats: Vec<Option<Repetition>>,
    return_tracks: Vec<Option<bool>>,
    chase: Vec<bool>,
    edited_channels: Vec<u16>,
    scratch: Vec<Scheduled>,
    /// Where the render calls of the next frames begin, or none if one begins with them.
    calls: Vec<u64>,
    held: Vec<reconcile::Held>,
    changes_at_edit: Vec<(usize, MidiEvent)>,
    pending_edit: Option<u64>,
    articulation: articulation::State,
    indexed_seam: Option<u64>,
    arrangement_seam: bool,
    restore_articulation: bool,
    changes: Vec<(SlotChange, Option<SlotCapture>)>,
    position: u64,
    anchor_sample: f64,
    sample_phase: f64,
    anchor_beat: f64,
    scene_bpm: Option<f64>,
    tempo_held: bool,
    scene_meter: Option<SessionMeter>,
    pending_scene: Option<Launch>,
    pending_scene_clock: Option<SceneBoundary>,
    scene_clock_change: Option<SceneClockChange>,
    active_scene: Option<Launch>,
    scene_follow: Option<SceneFollow>,
    reset: Option<Reset>,
    rng: u32,
}

impl MidiPlayer {
    pub(crate) fn new(timeline: &MidiTimeline, audio_enabled: bool) -> Self {
        let count = timeline.tracks.len();
        let mut articulation = articulation::State::new(count, MAX_BLOCK_EVENTS);
        if timeline.has_articulations {
            articulation.reserve();
        }
        Self {
            timeline_identity: timeline.identity,
            tempo: timeline.tempo.clone(),
            sample_rate: timeline.sample_rate,
            scene_count: timeline.scenes.len(),
            quant: timeline.quant,
            audio_enabled,
            arrangement_running: true,
            sources: vec![Source::Arrangement; count],
            launches: vec![None; count],
            launch_revision: 0,
            repeats: vec![None; count],
            return_tracks: vec![None; count],
            chase: vec![false; count],
            edited_channels: vec![0; count],
            scratch: Vec::with_capacity(MAX_BLOCK_EVENTS),
            calls: Vec::with_capacity(MAX_CALLS),
            held: Vec::with_capacity(MAX_BLOCK_EVENTS),
            changes_at_edit: Vec::with_capacity(MAX_BLOCK_EVENTS),
            pending_edit: None,
            articulation,
            indexed_seam: None,
            arrangement_seam: false,
            restore_articulation: false,
            changes: Vec::with_capacity(count.saturating_mul(4)),
            position: 0,
            anchor_sample: 0.0,
            sample_phase: 0.0,
            anchor_beat: 0.0,
            scene_bpm: None,
            tempo_held: false,
            scene_meter: None,
            pending_scene: None,
            pending_scene_clock: None,
            scene_clock_change: None,
            active_scene: None,
            scene_follow: None,
            reset: None,
            rng: (timeline.seed as u32).max(1),
        }
    }

    fn clock(&self) -> Clock<'_> {
        Clock::anchored(
            &self.tempo,
            self.sample_rate,
            self.anchor_sample,
            self.sample_phase,
            self.anchor_beat,
            self.scene_bpm,
        )
    }

    /// Rebind launches and active slots after a tempo, custom approval or sample-rate change. Tracks,
    /// scenes and slot lengths must match.
    pub fn rebind_session(
        &mut self,
        old: &MidiTimeline,
        next: &MidiTimeline,
        replacement: &mut Self,
    ) -> bool {
        if !self.can_rebind_session(old, next, replacement) {
            return false;
        }
        let slot_after = |track: usize, slot: usize| {
            let before = old.tracks[track].slots.get(slot)?;
            slot_index(&next.tracks[track], before.scene)
        };
        let beat = self.beat();
        for (track, source) in self.sources.iter_mut().enumerate() {
            if let Source::Slot { index, follow, .. } = source {
                let new_index = slot_after(track, *index).expect("validated active slot");
                let before = &old.tracks[track].slots[*index];
                follow.resume(before.rules, &next.tracks[track].slots[new_index], beat);
                *index = new_index;
            }
            if let Some(launch) = &mut self.launches[track]
                && let Some(index) = launch.slot
            {
                launch.slot = slot_after(track, index);
                if launch.slot.is_none() {
                    self.launches[track] = None;
                }
            }
            if let Some(repeat) = &mut self.repeats[track] {
                match slot_after(track, repeat.slot) {
                    Some(index) => repeat.slot = index,
                    None => self.repeats[track] = None,
                }
            }
        }
        self.rebind_scenes(old, next, Some);
        if old.sample_rate != next.sample_rate {
            // Slot starts and pending launches are in beats. Only the clock and seam use frames.
            let beat = self.beat();
            self.sample_rate = next.sample_rate;
            self.position = replacement.position;
            self.sample_phase = replacement.sample_phase;
            if self.scene_bpm.is_some() {
                self.anchor_beat = beat;
                self.anchor_sample = self.position as f64 + self.sample_phase;
            }
            self.indexed_seam = None;
            self.chase.fill(true);
        }
        self.articulation
            .adopt_prepared_storage(&mut replacement.articulation);
        self.quant = next.quant;
        self.tempo_held = replacement.tempo_held;
        self.timeline_identity = next.identity;
        true
    }

    /// Rebind a tempo-only graph at the given playhead. A slot plays on its own beat counter, so it
    /// keeps its phase when the playhead lands on another beat, and a waiting launch takes the next
    /// boundary from there. A new project tempo replaces the one a scene set.
    pub fn rebind_session_tempo(
        &mut self,
        old: &MidiTimeline,
        next: &MidiTimeline,
        replacement: &mut Self,
        (frame, phase): (u64, f64),
    ) -> bool {
        if !self.rebind_session(old, next, replacement) {
            return false;
        }
        if self.retime(replacement, (frame, phase)) {
            // The old pass of the Arrangement ends, and the notes at the new beat start.
            self.arrangement_seam = true;
        }
        true
    }

    /// Go on from `(frame, phase)` at the tempo that `prepared` holds. The notes of the
    /// Arrangement neither start nor end here. Returns whether the playhead's beat moved.
    pub fn retime(&mut self, prepared: &mut Self, (frame, phase): (u64, f64)) -> bool {
        let before = self.beat();
        std::mem::swap(&mut self.tempo, &mut prepared.tempo);
        self.position = frame;
        self.sample_phase = phase;
        if self.scene_bpm.is_some() && self.tempo == prepared.tempo {
            self.anchor_beat = before;
            self.anchor_sample = frame as f64 + phase;
        } else {
            self.set_arrangement_position(frame, phase);
        }
        self.indexed_seam = None;
        let seam = self.arrangement_seam;
        let moved = self.follow_playhead(before);
        self.arrangement_seam = seam;
        moved
    }

    /// Reissue the current source's notes and controllers on the next render.
    pub fn chase_track(&mut self, track: usize) {
        if let Some(chase) = self.chase.get_mut(track) {
            *chase = true;
        }
    }

    /// Locate the active audio slot before a tempo-only replacement is installed.
    pub fn active_audio_slot_at_tempo(
        &self,
        timeline: &MidiTimeline,
        replacement: &Self,
        (position, phase): (u64, f64),
        track: usize,
    ) -> Option<(usize, u64)> {
        self.active_slot(timeline, track)?;
        let before = self.beat();
        let scene_bpm = self.scene_bpm.filter(|_| self.tempo == replacement.tempo);
        let (anchor_sample, anchor_beat) = if scene_bpm.is_some() {
            (position as f64 + phase, before)
        } else {
            (0.0, 0.0)
        };
        let clock = Clock::anchored(
            &replacement.tempo,
            self.sample_rate,
            anchor_sample,
            phase,
            anchor_beat,
            scene_bpm,
        );
        let shift = clock.beat(position as f64) - before;
        self.active_audio_slot_on_clock(timeline, &clock, position, shift, track)
    }

    pub fn active_audio_slot_frame(
        &self,
        timeline: &MidiTimeline,
        track: usize,
    ) -> Option<(usize, u64)> {
        self.active_audio_slot_on_clock(timeline, &self.clock(), self.position, 0.0, track)
    }

    fn active_audio_slot_on_clock(
        &self,
        timeline: &MidiTimeline,
        clock: &Clock<'_>,
        position: u64,
        shift: f64,
        track: usize,
    ) -> Option<(usize, u64)> {
        self.ensure_timeline(timeline).ok()?;
        let Source::Slot { index, start, .. } = *self.sources.get(track)? else {
            return None;
        };
        let start = start + shift;
        let slot = &timeline.tracks[track].slots[index];
        let cycle = if slot.looped() {
            Self::audio_cycle(clock, position, start, slot.length())
                .ok()?
                .0
        } else {
            start
        };
        Some((slot.scene, clock.frames_since(cycle, position)))
    }

    /// Exchange just the edited notes. The same operation rolls back the preview.
    pub fn swap_slot_notes(
        &mut self,
        timeline: &mut MidiTimeline,
        edit: &mut crate::SlotNotes,
    ) -> bool {
        use std::mem::swap;

        if self.timeline_identity != timeline.identity {
            return false;
        }
        let (track, scene) = edit.target();
        let Some(row) = timeline.tracks.get_mut(track) else {
            return false;
        };
        let Some(index) = slot_index(row, scene) else {
            return false;
        };
        let SlotContent::Midi(clip) = &mut row.slots[index].content else {
            return false;
        };
        if clip.length != edit.length || clip.loop_region.is_some() != edit.looped {
            return false;
        }
        if matches!(self.sources[track], Source::Slot { index: active, .. } if index == active) {
            self.edited_channels[track] |= row.channels;
            self.chase[track] = true;
        }
        swap(&mut clip.notes, &mut edit.notes);
        swap(&mut clip.max_shift_ms, &mut edit.max_shift_ms);
        swap(&mut clip.tail, &mut edit.tail);
        swap(&mut row.slots[index].voices, &mut edit.voices);
        swap(&mut row.channels, &mut edit.channels);
        true
    }

    /// Check whether the current Session can be transferred to a prepared player.
    pub fn can_rebind_session(
        &self,
        old: &MidiTimeline,
        next: &MidiTimeline,
        replacement: &Self,
    ) -> bool {
        if self.timeline_identity != old.identity
            || replacement.timeline_identity != next.identity
            || self.audio_enabled != replacement.audio_enabled
            || old.scenes.len() != next.scenes.len()
            || old.tracks.len() != next.tracks.len()
        {
            return false;
        }
        self.sources.iter().enumerate().all(|(track, source)| {
            let Source::Slot { index, .. } = *source else {
                return true;
            };
            let Some(before) = old.tracks[track].slots.get(index) else {
                return false;
            };
            slot_index(&next.tracks[track], before.scene).is_some_and(|index| {
                let after = &next.tracks[track].slots[index];
                before.looped() == after.looped() && before.length() == after.length()
            })
        })
    }

    fn rebind_scenes(
        &mut self,
        old: &MidiTimeline,
        next: &MidiTimeline,
        scene_after: impl Fn(usize) -> Option<usize>,
    ) {
        fn rebind<T>(
            request: &mut Option<T>,
            scene: impl Fn(&mut T) -> &mut usize,
            scene_after: impl Fn(usize) -> Option<usize>,
        ) {
            if let Some(value) = request {
                let scene = scene(value);
                match scene_after(*scene) {
                    Some(after) => *scene = after,
                    None => *request = None,
                }
            }
        }
        let playing = self.active_scene.map(|active| old.scenes[active.scene]);
        rebind(
            &mut self.pending_scene,
            |launch| &mut launch.scene,
            &scene_after,
        );
        rebind(
            &mut self.scene_follow,
            |launch| &mut launch.scene,
            &scene_after,
        );
        rebind(
            &mut self.pending_scene_clock,
            |boundary| &mut boundary.launch.scene,
            &scene_after,
        );
        rebind(
            &mut self.scene_clock_change,
            |change| &mut change.scene,
            &scene_after,
        );
        rebind(
            &mut self.active_scene,
            |launch| &mut launch.scene,
            &scene_after,
        );
        match (self.active_scene, playing) {
            (Some(active), Some(previous))
                if old.follow != next.follow
                    || old.quant != next.quant
                    || previous.follow != next.scenes[active.scene].follow
                    || self.scene_follow.is_some_and(|follow| {
                        follow.scene != (active.scene + 1) % next.scenes.len()
                    }) =>
            {
                self.scene_follow = active.follow(next);
            }
            (None, Some(_)) => self.scene_follow = None,
            _ => {}
        }
        self.scene_count = next.scenes.len();
        self.refresh_pending_scene();
    }

    /// Keep the Session running on a timeline whose tracks were added, deleted or moved, or whose
    /// slots were edited, at the same tempo. Nota ea4778c2 keeps a slot player with its track in
    /// every graph (EngineLifecycle.cpp:170), and moves it with its scene
    /// (EngineSessionScenes.cpp 261-326).
    ///
    /// `previous_track` gives the index in `old` for a track of `next`, or `None` for a new track.
    /// `scene_after` gives the new row of a scene of `old`, or `None` for a deleted one.
    /// A track releases its voices and starts the current notes again if those notes changed.
    /// All other voices may continue. `chase_track` restarts them where they do not.
    pub fn rebind_session_tracks(
        &mut self,
        old: &MidiTimeline,
        next: &mut MidiTimeline,
        replacement: &mut Self,
        previous_track: impl Fn(usize) -> Option<usize>,
        scene_after: impl Fn(usize) -> Option<usize>,
    ) -> bool {
        use std::mem::swap;

        if self.timeline_identity != old.identity
            || replacement.timeline_identity != next.identity
            || self.sample_rate != next.sample_rate
        {
            return false;
        }
        let beat = self.beat();
        let idle = if self.arrangement_running {
            Source::Arrangement
        } else {
            Source::Silence
        };
        for (track, row) in next.tracks.iter().enumerate() {
            let Some(from) = previous_track(track) else {
                replacement.sources[track] = idle;
                // It stays silent until its next note, like any added track.
                continue;
            };
            let before = &old.tracks[from];
            let slot_after = |slot: usize| slot_index(row, scene_after(before.slots[slot].scene)?);
            let edit = &mut next.edit;
            let mut same_switches = true;
            let mut continues = |old_notes: crate::Voices, notes: crate::Voices| {
                same_switches = old_notes.switches == notes.switches;
                old_notes.same(notes) && edit.renumber(notes, &old.edit, old_notes)
            };
            let mut same_voices = true;
            replacement.sources[track] = match self.sources[from] {
                Source::Slot {
                    index,
                    start,
                    launched,
                    mut follow,
                    gain,
                } => match slot_after(index) {
                    Some(after) => {
                        let before_slot = &before.slots[index];
                        let after_slot = &row.slots[after];
                        let in_first_pass =
                            beat - start < before_slot.length().min(after_slot.length());
                        same_voices = if in_first_pass {
                            same_switches =
                                before_slot.voices.switches == after_slot.voices.switches;
                            before_slot.voices.same_slot_notes(after_slot.voices)
                                && edit.renumber(after_slot.voices, &old.edit, before_slot.voices)
                        } else {
                            continues(before_slot.voices, after_slot.voices)
                        };
                        follow.resume(before_slot.rules, after_slot, beat);
                        Source::Slot {
                            index: after,
                            start,
                            launched,
                            follow,
                            gain,
                        }
                    }
                    None => {
                        same_voices = false;
                        idle
                    }
                },
                Source::Arrangement => {
                    // At a loop seam, the old pass ends note by note and the new one starts whole.
                    same_voices = continues(before.arrangement_voices, row.arrangement_voices)
                        || self.arrangement_seam;
                    Source::Arrangement
                }
                Source::Silence => Source::Silence,
            };
            replacement.launches[track] = self.launches[from].and_then(|mut launch| {
                if let Some(slot) = launch.slot {
                    launch.slot = Some(slot_after(slot)?);
                }
                match scene_after(launch.timing.scene) {
                    Some(scene) => launch.timing.scene = scene,
                    None if launch.origin == LaunchOrigin::Recording => return None,
                    // The stop itself stays queued (EngineSessionScenes.cpp 208-214).
                    None => {}
                }
                Some(launch)
            });
            replacement.repeats[track] = self.repeats[from].and_then(|repeat| {
                Some(Repetition {
                    slot: slot_after(repeat.slot)?,
                    scene: scene_after(repeat.scene)?,
                    ..repeat
                })
            });
            replacement.return_tracks[track] = self.return_tracks[from];
            if !same_switches {
                replacement.articulation.flush_track(track);
            }
            replacement.chase[track] = self.chase[from] || !same_voices;
            replacement.edited_channels[track] =
                self.edited_channels[from] | if same_voices { 0 } else { before.channels };
        }
        swap(&mut self.audio_enabled, &mut replacement.audio_enabled);
        swap(&mut self.sources, &mut replacement.sources);
        swap(&mut self.launches, &mut replacement.launches);
        swap(&mut self.repeats, &mut replacement.repeats);
        swap(&mut self.return_tracks, &mut replacement.return_tracks);
        swap(&mut self.chase, &mut replacement.chase);
        swap(&mut self.edited_channels, &mut replacement.edited_channels);
        // Its capacity depends on the number of tracks.
        swap(&mut self.changes, &mut replacement.changes);
        next.edit.finish_renumbering();
        self.articulation.move_tracks(
            &mut replacement.articulation,
            self.position,
            previous_track,
            |note| next.edit.source(old.edit.voice(note)),
        );
        self.rebind_scenes(old, next, scene_after);
        self.quant = next.quant;
        self.tempo_held = replacement.tempo_held;
        swap(
            &mut self.timeline_identity,
            &mut replacement.timeline_identity,
        );
        true
    }

    /// Say that a manual tempo leads over the Tempo lane, so that a scene's tempo keeps the beat.
    pub fn hold_tempo(&mut self, held: bool) {
        self.tempo_held = held;
    }

    pub fn sample_phase(&self) -> f64 {
        self.sample_phase
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn beat(&self) -> f64 {
        self.clock().beat(self.position as f64)
    }

    pub fn bpm(&self) -> f64 {
        self.scene_bpm
            .unwrap_or_else(|| self.tempo.clock_bpm(self.beat()))
    }

    pub fn scene_bpm_override(&self) -> Option<f64> {
        self.scene_bpm
    }

    pub fn take_scene_clock_change(&mut self) -> Option<SceneClockChange> {
        self.scene_clock_change.take()
    }

    pub fn scene_meter(&self) -> Option<SessionMeter> {
        self.scene_meter
    }

    /// The signature that a scene set before this player took over.
    pub fn set_scene_meter(&mut self, meter: Option<SessionMeter>) {
        self.scene_meter = meter;
    }

    pub fn active_scene(&self) -> Option<usize> {
        self.active_scene.map(|launch| launch.scene)
    }

    pub fn active_slot(&self, timeline: &MidiTimeline, track: usize) -> Option<(usize, f64)> {
        self.ensure_timeline(timeline).ok()?;
        if self.return_tracks.get(track)?.is_some() {
            return None;
        }
        match *self.sources.get(track)? {
            Source::Slot {
                index, launched, ..
            } => Some((timeline.tracks[track].slots[index].scene, launched)),
            _ => None,
        }
    }

    /// The active slot's position in local beats, including loop and legato phase.
    pub fn active_slot_position(&self, timeline: &MidiTimeline, track: usize) -> Option<f64> {
        self.active_slot(timeline, track)?;
        let Source::Slot { index, start, .. } = self.sources[track] else {
            return None;
        };
        let length = timeline.tracks[track].slots[index].length();
        Some((self.beat() - start).rem_euclid(length))
    }

    /// Unwrapped slot phase and launch gain for a performance capture at `frame`.
    pub fn active_slot_capture(
        &self,
        timeline: &MidiTimeline,
        track: usize,
        frame: u64,
    ) -> Option<(usize, f64, f32)> {
        let (scene, _) = self.active_slot(timeline, track)?;
        let Source::Slot { start, gain, .. } = self.sources[track] else {
            return None;
        };
        Some((
            scene,
            (self.clock().beat(frame as f64) - start).max(0.0),
            gain,
        ))
    }

    /// Return one track at the current callback boundary, without launch quantization.
    /// The caller may report the stopped slot itself when it publishes synchronous changes.
    pub fn return_track_to_arrangement(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        report_change: bool,
    ) -> Result<Option<usize>, MidiError> {
        self.launchable_track(timeline, track)?;
        self.cancel_slot(track);
        self.repeats[track] = None;
        let stopped = self.active_slot(timeline, track).map(|(scene, _)| scene);
        if stopped.is_some() {
            self.return_tracks[track] = Some(report_change);
        }
        Ok(stopped)
    }

    // A scene committed at the block boundary is still pending until its first sample.
    pub fn pending_scene(&self) -> Option<usize> {
        self.pending_scene.map(|launch| launch.scene)
    }

    /// Includes rescheduling the same row by a follow action before the launch point.
    pub fn launch_revision(&self) -> u64 {
        self.launch_revision
    }

    pub fn queued_slot(&self, track: usize) -> Option<(usize, bool)> {
        let scene = self.pending_slot(track)?;
        let direct =
            self.launches[track].is_some_and(|request| request.origin == LaunchOrigin::Slot);
        Some((scene, direct))
    }

    pub fn cancellable_scene(&self) -> Option<usize> {
        self.pending_scene
            .filter(|request| {
                !self.launches.iter().flatten().any(|launch| {
                    launch.origin == LaunchOrigin::Scene
                        && launch.timing.scene == request.scene
                        && launch.committed
                })
            })
            .map(|launch| launch.scene)
    }

    pub fn pending_scene_frame(&self) -> Option<u64> {
        self.pending_scene_launch_beat()
            .map(|beat| self.clock().frame(beat, 0.0).max(self.position))
    }

    pub fn pending_scene_launch_beat(&self) -> Option<f64> {
        self.pending_scene.map(|launch| launch.beat)
    }

    pub fn pending_slot(&self, track: usize) -> Option<usize> {
        match *self.launches.get(track)? {
            Some(launch) => ((launch.slot.is_some() || launch.origin == LaunchOrigin::Recording)
                && !launch.committed)
                .then_some(launch.timing.scene),
            None => self.repeats[track].map(|repeat| repeat.scene),
        }
    }

    pub fn queue_slot(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
    ) -> Result<u64, MidiError> {
        self.queue_slot_with_velocity(timeline, track, scene, 1.0)
    }

    pub fn queue_slot_with_velocity(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
        velocity: f32,
    ) -> Result<u64, MidiError> {
        self.queue_slot_request(timeline, track, scene, velocity, false, false)
    }

    pub fn queue_slot_immediate(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
    ) -> Result<u64, MidiError> {
        self.queue_slot_request(timeline, track, scene, 1.0, true, true)
    }

    pub fn queue_slot_relaunch(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
    ) -> Result<u64, MidiError> {
        self.queue_slot_request(timeline, track, scene, 1.0, false, true)
    }

    pub fn queue_empty_recording(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
        immediate: bool,
    ) -> Result<u64, MidiError> {
        self.queue_recording_slot(timeline, track, scene, immediate, true)
    }

    pub fn queue_recording_slot(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
        immediate: bool,
        use_clip_quant: bool,
    ) -> Result<u64, MidiError> {
        let track_data = self.launchable_track(timeline, track)?;
        if scene >= self.scene_count {
            return Err(MidiError::Scene(scene));
        }
        let slot = slot_index(track_data, scene).filter(|_| track_data.kind == TrackKind::Midi);
        let own_quant = use_clip_quant
            .then_some(slot)
            .flatten()
            .map(|index| track_data.slots[index].rules.quant)
            .filter(|quant| *quant >= 0.0);
        let quantum = if immediate {
            0.0
        } else {
            own_quant.unwrap_or(self.quant)
        };
        self.repeats[track] = None;
        let beat = self.launch_beat(self.beat(), quantum);
        Ok(self.schedule_track(
            track,
            TrackLaunch {
                timing: Launch { scene, beat },
                quantum,
                origin: LaunchOrigin::Recording,
                committed: false,
                slot,
                gain: 1.0,
            },
        ))
    }

    fn queue_slot_request(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
        velocity: f32,
        immediate: bool,
        force_launch: bool,
    ) -> Result<u64, MidiError> {
        self.ensure_timeline(timeline)?;
        if !velocity.is_finite() {
            return Err(MidiError::Field("launch velocity"));
        }
        if scene >= self.scene_count {
            return Err(MidiError::Scene(scene));
        }
        let track_data = self.launchable_track(timeline, track)?;
        let slot = slot_index(track_data, scene);
        let mode = slot.map(|index| track_data.slots[index].rules.launch_mode);
        let toggle_stop = !force_launch
            && mode == Some(SlotMode::Toggle)
            && self
                .active_slot(timeline, track)
                .is_some_and(|(active, _)| active == scene)
            && self.launches[track].is_none();
        let Some(slot) = slot.filter(|_| !toggle_stop) else {
            let quantum = if immediate { 0.0 } else { self.quant };
            return Ok(self.schedule_empty_slot(track, scene, quantum, LaunchOrigin::Slot));
        };
        let rules = track_data.slots[slot].rules;
        let gain = 1.0 - rules.velocity_amount * (1.0 - velocity.clamp(0.0, 1.0));
        let quantum = if immediate {
            0.0
        } else if rules.quant < 0.0 {
            self.quant
        } else {
            rules.quant
        };
        let beat = self.launch_beat(self.beat(), quantum);
        let period = if quantum > 0.0 { quantum } else { 0.25 };
        let next_repeat = if quantum > 0.0 {
            beat + period
        } else {
            let boundary = quantize(beat, period);
            if boundary > beat {
                boundary
            } else {
                boundary + period
            }
        };
        self.repeats[track] = (rules.launch_mode == SlotMode::Repeat).then_some(Repetition {
            scene,
            slot,
            beat: next_repeat,
            quantum: period,
            gain,
        });
        Ok(self.schedule_track(
            track,
            TrackLaunch {
                timing: Launch { scene, beat },
                quantum,
                origin: LaunchOrigin::Slot,
                committed: false,
                slot: Some(slot),
                gain,
            },
        ))
    }

    pub fn release_slot(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        scene: usize,
    ) -> Result<Option<u64>, MidiError> {
        let track_data = self.launchable_track(timeline, track)?;
        if scene >= self.scene_count {
            return Err(MidiError::Scene(scene));
        }
        let Some(slot) = slot_index(track_data, scene) else {
            return Ok(None);
        };
        if !matches!(
            track_data.slots[slot].rules.launch_mode,
            SlotMode::Gate | SlotMode::Repeat
        ) {
            return Ok(None);
        }
        let playing = self
            .active_slot(timeline, track)
            .is_some_and(|(active, _)| active == scene);
        let waiting = self.launches[track].is_some_and(|launch| launch.slot == Some(slot));
        Ok((playing || waiting).then(|| self.schedule_stop(track, scene)))
    }

    pub fn stop_slot(&mut self, timeline: &MidiTimeline, track: usize) -> Result<u64, MidiError> {
        self.launchable_track(timeline, track)?;
        let scene = self
            .pending_slot(track)
            .or_else(|| self.active_slot(timeline, track).map(|(scene, _)| scene))
            .unwrap_or(0);
        Ok(self.schedule_stop(track, scene))
    }

    pub fn stop_scene(
        &mut self,
        timeline: &MidiTimeline,
        scene: usize,
    ) -> Result<Option<u64>, MidiError> {
        self.ensure_timeline(timeline)?;
        if scene >= self.scene_count {
            return Err(MidiError::Scene(scene));
        }
        Ok(self.stop_matching_slots(timeline, |current| current == scene))
    }

    pub fn stop_all_session(&mut self, timeline: &MidiTimeline) -> Result<Option<u64>, MidiError> {
        self.ensure_timeline(timeline)?;
        self.scene_follow = None;
        self.active_scene = None;
        self.pending_scene_clock = None;
        let stopped = self.stop_matching_slots(timeline, |_| true);
        self.cancel_scene();
        Ok(stopped)
    }

    fn stop_matching_slots(
        &mut self,
        timeline: &MidiTimeline,
        matches_scene: impl Fn(usize) -> bool,
    ) -> Option<u64> {
        let mut scheduled = None;
        for track in 0..self.sources.len() {
            let playing = self.active_slot(timeline, track).map(|(scene, _)| scene);
            let pending = self.launches[track]
                .filter(|launch| launch.slot.is_some())
                .map(|launch| launch.timing.scene);
            if let Some(scene) = playing
                .filter(|&scene| matches_scene(scene))
                .or_else(|| pending.filter(|&scene| matches_scene(scene)))
            {
                scheduled = Some(self.schedule_stop(track, scene));
            }
        }
        scheduled
    }

    pub fn validate_slot_target(
        &self,
        timeline: &MidiTimeline,
        track: usize,
        scene: Option<usize>,
    ) -> Result<(), MidiError> {
        if let Some(scene) = scene.filter(|&scene| scene >= self.scene_count) {
            return Err(MidiError::Scene(scene));
        }
        self.launchable_track(timeline, track).map(|_| ())
    }

    fn launchable_track<'a>(
        &self,
        timeline: &'a MidiTimeline,
        track: usize,
    ) -> Result<&'a Track, MidiError> {
        self.ensure_timeline(timeline)?;
        let track_data = timeline.tracks.get(track).ok_or(MidiError::Track(track))?;
        if track_data.kind == TrackKind::Other
            || (track_data.kind == TrackKind::Audio && !self.audio_enabled)
        {
            return Err(MidiError::SlotTrack(track));
        }
        Ok(track_data)
    }

    fn schedule_stop(&mut self, track: usize, scene: usize) -> u64 {
        self.schedule_empty_slot(track, scene, self.quant, LaunchOrigin::Slot)
    }

    fn schedule_empty_slot(
        &mut self,
        track: usize,
        scene: usize,
        quantum: f64,
        origin: LaunchOrigin,
    ) -> u64 {
        self.schedule_slot(track, scene, quantum, origin, None)
    }

    fn schedule_slot(
        &mut self,
        track: usize,
        scene: usize,
        quantum: f64,
        origin: LaunchOrigin,
        slot: Option<usize>,
    ) -> u64 {
        self.repeats[track] = None;
        let beat = self.launch_beat(self.beat(), quantum);
        self.schedule_track(
            track,
            TrackLaunch {
                timing: Launch { scene, beat },
                quantum,
                origin,
                committed: false,
                slot,
                gain: 1.0,
            },
        )
    }

    fn schedule_track(&mut self, track: usize, launch: TrackLaunch) -> u64 {
        self.launch_revision = self.launch_revision.wrapping_add(1);
        let previous = self.launches[track].replace(launch);
        if previous.is_some_and(|launch| launch.origin == LaunchOrigin::Scene) {
            self.refresh_pending_scene();
        }
        self.clock()
            .frame(launch.timing.beat, 0.0)
            .max(self.position)
    }

    pub fn cancel_slot(&mut self, track: usize) -> bool {
        self.pending_slot(track)
            .is_some_and(|scene| self.cancel_slots_if_pending(scene, [track]))
    }

    pub fn cancel_slots_if_pending(
        &mut self,
        scene: usize,
        tracks: impl IntoIterator<Item = usize>,
    ) -> bool {
        let mut cancelled = false;
        let mut scene_changed = false;
        for track in tracks {
            if self.pending_slot(track) == Some(scene) {
                scene_changed |= self.launches[track]
                    .take()
                    .is_some_and(|launch| launch.origin == LaunchOrigin::Scene);
                self.repeats[track] = None;
                cancelled = true;
            }
        }
        if scene_changed {
            self.refresh_pending_scene();
        }
        if cancelled {
            self.launch_revision = self.launch_revision.wrapping_add(1);
        }
        cancelled
    }

    pub fn queue_scene(&mut self, timeline: &MidiTimeline, scene: usize) -> Result<u64, MidiError> {
        self.queue_scene_with_clock_running(timeline, scene, true)
    }

    pub fn queue_scene_with_clock_running(
        &mut self,
        timeline: &MidiTimeline,
        scene: usize,
        running: bool,
    ) -> Result<u64, MidiError> {
        self.ensure_timeline(timeline)?;
        let beat = self.beat();
        self.schedule_scene(timeline, scene, None, |player, quant| {
            player.launch_beat(beat, quant)
        })?;
        if !running {
            self.apply_scene_clock(timeline, scene);
            if let Some(boundary) = &mut self.pending_scene_clock {
                boundary.apply_clock = false;
            }
        }
        Ok(self.pending_scene_frame().unwrap_or(self.position))
    }

    pub fn queue_landing_scene(
        &mut self,
        timeline: &MidiTimeline,
        scene: usize,
        quantum: Option<f64>,
    ) -> Result<u64, MidiError> {
        self.ensure_timeline(timeline)?;
        let beat = self.beat();
        self.schedule_scene(timeline, scene, quantum, |player, quant| {
            player.launch_beat(beat, quant)
        })
    }

    fn schedule_scene(
        &mut self,
        timeline: &MidiTimeline,
        scene: usize,
        force_global: Option<f64>,
        boundary: impl Fn(&Self, f64) -> f64,
    ) -> Result<u64, MidiError> {
        let row = timeline.scenes.get(scene).ok_or(MidiError::Scene(scene))?;
        if row.has_audio && !self.audio_enabled {
            return Err(MidiError::SessionAudio(scene));
        }
        let quantum = force_global.unwrap_or(self.quant);
        let scene_beat = boundary(self, quantum);
        self.launch_revision = self.launch_revision.wrapping_add(1);
        for launch in &mut self.launches {
            if launch.is_some_and(|launch| launch.origin == LaunchOrigin::Scene) {
                *launch = None;
            }
        }
        for (index, track) in timeline.tracks.iter().enumerate() {
            if track.kind == TrackKind::Other
                || (track.kind == TrackKind::Audio && !self.audio_enabled)
            {
                continue;
            }
            let slot = slot_index(track, scene);
            if slot.is_none() && track.no_stop.contains(&scene) {
                continue;
            }
            let quant = force_global.unwrap_or_else(|| {
                slot.map(|index| track.slots[index].rules.quant)
                    .filter(|quant| *quant >= 0.0)
                    .unwrap_or(self.quant)
            });
            self.repeats[index] = None;
            self.launches[index] = Some(TrackLaunch {
                timing: Launch {
                    scene,
                    beat: boundary(self, quant),
                },
                quantum: quant,
                origin: LaunchOrigin::Scene,
                committed: false,
                slot,
                gain: 1.0,
            });
        }
        let first = self.first_scene_track_beat(scene).unwrap_or(scene_beat);
        self.pending_scene = Some(Launch { scene, beat: first });
        self.pending_scene_clock = Some(SceneBoundary {
            launch: Launch {
                scene,
                beat: scene_beat,
            },
            follow_from: scene_beat,
            quantum,
            apply_clock: true,
        });
        Ok(self.clock().frame(first, 0.0).max(self.position))
    }

    fn first_scene_track_beat(&self, scene: usize) -> Option<f64> {
        self.launches
            .iter()
            .flatten()
            .filter(|launch| launch.origin == LaunchOrigin::Scene && launch.timing.scene == scene)
            .map(|launch| launch.timing.beat)
            .min_by(f64::total_cmp)
    }

    fn refresh_pending_scene(&mut self) {
        if let Some(Launch { scene, .. }) = self.pending_scene {
            self.pending_scene = self
                .first_scene_track_beat(scene)
                .map(|beat| Launch { scene, beat });
            if self.pending_scene.is_none() {
                self.pending_scene_clock = None;
            }
        }
    }

    pub fn scene_queued(&self, scene: usize) -> bool {
        self.cancellable_scene() == Some(scene)
            || self.launches.iter().flatten().any(|launch| {
                launch.timing.scene == scene
                    && !launch.committed
                    && launch.slot.is_some()
                    && launch.origin == LaunchOrigin::Slot
            })
    }

    pub fn cancel_scene(&mut self) -> bool {
        self.cancellable_scene()
            .is_some_and(|scene| self.cancel_scene_row(scene))
    }

    pub fn cancel_scene_row(&mut self, scene: usize) -> bool {
        let waiting = self.cancellable_scene() == Some(scene);
        if waiting {
            self.pending_scene = None;
            self.pending_scene_clock = None;
        }
        let mut cancelled = waiting;
        for (launch, repeat) in self.launches.iter_mut().zip(&mut self.repeats) {
            if launch.is_some_and(|launch| {
                !launch.committed
                    && launch.timing.scene == scene
                    && (waiting || (launch.origin == LaunchOrigin::Slot && launch.slot.is_some()))
            }) {
                *launch = None;
                *repeat = None;
                cancelled = true;
            }
        }
        if cancelled {
            self.launch_revision = self.launch_revision.wrapping_add(1);
        }
        cancelled
    }

    pub fn return_to_arrangement(&mut self) {
        if !matches!(self.reset, Some(Reset::Seek)) {
            self.reset = Some(Reset::Return);
        }
        self.arrangement_running = true;
        self.active_scene = None;
        self.pending_scene = None;
        self.pending_scene_clock = None;
        self.scene_follow = None;
        self.launch_revision = self.launch_revision.wrapping_add(1);
        self.launches.fill(None);
        self.repeats.fill(None);
        self.return_tracks.fill(None);
    }

    pub fn seek(&mut self, frame: u64) {
        self.seek_with_phase(frame, 0.0);
    }

    pub fn seek_with_phase(&mut self, frame: u64, phase: f64) {
        self.indexed_seam = None;
        self.arrangement_seam = false;
        self.restore_articulation = false;
        self.return_to_arrangement();
        self.reset = Some(Reset::Seek);
        self.set_arrangement_position(frame, phase);
    }

    pub fn wrap_arrangement(&mut self, landing: u64, indexed_seam: Option<u64>) {
        self.wrap_arrangement_with_phase(landing, 0.0, indexed_seam);
    }

    pub fn wrap_arrangement_with_phase(
        &mut self,
        landing: u64,
        phase: f64,
        indexed_seam: Option<u64>,
    ) {
        self.return_to_arrangement();
        self.set_arrangement_position(landing, phase);
        self.restore_articulation = false;
        self.arrangement_seam = true;
        self.indexed_seam = indexed_seam;
    }

    pub fn has_active_or_pending_slots(&self) -> bool {
        self.sources
            .iter()
            .any(|source| matches!(source, Source::Slot { .. }))
            || self
                .launches
                .iter()
                .flatten()
                .any(|launch| launch.slot.is_some())
    }

    pub fn has_session_source(&self) -> bool {
        !self.arrangement_running
            || self
                .sources
                .iter()
                .any(|source| matches!(source, Source::Slot { .. }))
            || self.launches.iter().any(Option::is_some)
            || self.pending_scene.is_some()
            || self.pending_scene_clock.is_some()
            || self.scene_follow.is_some()
    }

    pub fn arrangement_source(&self, track: usize) -> bool {
        matches!(self.sources.get(track), Some(Source::Arrangement))
    }

    /// Whether the track plays the Arrangement and no launch waits for it.
    pub fn follows_arrangement(&self, track: usize) -> bool {
        self.arrangement_source(track) && self.launches[track].is_none()
    }

    /// Wrap the Arrangement clock without resetting clip-local phase or held Session voices.
    /// Waiting clips start here. Their scene keeps its tempo and follow position in the song,
    /// which a loop that ends before it never reaches (EngineSession.cpp 266-284).
    pub fn wrap_session(&mut self, landing: u64) {
        self.wrap_session_with_phase(landing, 0.0);
    }

    pub fn wrap_session_with_phase(&mut self, landing: u64, phase: f64) {
        let (beat, _) = self.move_session_clock(landing, phase, false);
        for request in self.launches.iter_mut().flatten() {
            request.timing.beat = beat;
        }
        if let Some(request) = &mut self.pending_scene {
            request.beat = beat;
        }
    }

    /// Move the Arrangement playhead while preserving Session clip phase and launch requests.
    pub fn seek_session(&mut self, frame: u64) {
        self.seek_session_with_phase(frame, 0.0);
    }

    pub fn seek_session_with_phase(&mut self, frame: u64, phase: f64) {
        let (beat, delta) = self.move_session_clock(frame, phase, true);
        self.requantize_launches(beat, delta);
    }

    /// Give waiting launches the next boundary after the playhead moved to `beat`.
    fn requantize_launches(&mut self, beat: f64, delta: f64) {
        for (launch, repeat) in self.launches.iter_mut().zip(&mut self.repeats) {
            if let Some(launch) = launch {
                let boundary = quantize(beat, launch.quantum);
                if let Some(repeat) = repeat {
                    repeat.beat += boundary - (launch.timing.beat + delta);
                }
                launch.timing.beat = boundary;
            }
        }
        if let Some(request) = self.pending_scene {
            let boundary = self
                .pending_scene_clock
                .map_or(self.quant, |row| row.quantum);
            let next = self
                .first_scene_track_beat(request.scene)
                .unwrap_or_else(|| quantize(beat, boundary));
            self.pending_scene = Some(Launch {
                beat: next,
                ..request
            });
        }
    }

    fn move_session_clock(
        &mut self,
        frame: u64,
        phase: f64,
        preserve_scene_tempo: bool,
    ) -> (f64, f64) {
        let before = self.beat();
        let tempo = self.scene_bpm;
        self.set_arrangement_position(frame, phase);
        let beat = self.beat();
        if preserve_scene_tempo && tempo.is_some() {
            self.scene_bpm = tempo;
            self.anchor_sample = frame as f64 + self.sample_phase;
            self.anchor_beat = beat;
        }
        let delta = beat - before;
        self.shift_slots(delta);
        (beat, delta)
    }

    /// Move the slots that already play along with the playhead's beat.
    fn shift_slots(&mut self, delta: f64) {
        for source in &mut self.sources {
            if let Source::Slot {
                start,
                launched,
                follow,
                ..
            } = source
            {
                *start += delta;
                *launched += delta;
                follow.start += delta;
            }
        }
        for repeat in self.repeats.iter_mut().flatten() {
            repeat.beat += delta;
        }
        self.arrangement_seam = true;
    }

    pub fn has_articulation_holds(&self) -> bool {
        self.articulation.has_holds()
    }

    /// Release switches when a track is muted without moving its Session or Arrangement clock.
    pub fn set_articulation_enabled(&mut self, track: usize, enabled: bool) {
        self.articulation.set_enabled(track, enabled);
    }

    /// Align a freshly initialized player with a running indexed Arrangement.
    /// The caller retains its current instrument and controller state.
    pub fn sync_arrangement(&mut self, frame: u64) {
        self.sync_arrangement_with_phase(frame, 0.0);
    }

    pub fn sync_arrangement_with_phase(&mut self, frame: u64, phase: f64) {
        self.return_to_arrangement();
        self.sources.fill(Source::Arrangement);
        self.chase.fill(false);
        self.articulation.clear();
        self.indexed_seam = None;
        self.arrangement_seam = false;
        self.restore_articulation = true;
        self.reset = None;
        self.set_arrangement_position(frame, phase);
    }

    /// Start the Session clock with Arrangement playback suspended.
    pub fn sync_session_only(&mut self, frame: u64) {
        self.sync_session_only_with_phase(frame, 0.0);
    }

    pub fn sync_session_only_with_phase(&mut self, frame: u64, phase: f64) {
        self.sync_arrangement_with_phase(frame, phase);
        self.restore_articulation = false;
        self.arrangement_running = false;
        self.sources.fill(Source::Silence);
    }

    fn set_arrangement_position(&mut self, frame: u64, phase: f64) {
        self.position = frame;
        self.anchor_beat = 0.0;
        self.anchor_sample = 0.0;
        self.sample_phase = phase;
        self.scene_bpm = None;
    }

    pub fn process(
        &mut self,
        timeline: &MidiTimeline,
        frames: u32,
        emit: impl FnMut(MidiEvent),
    ) -> Result<(), MidiError> {
        self.process_with_changes(timeline, frames, emit, |_| {})
    }

    pub fn process_with_changes(
        &mut self,
        timeline: &MidiTimeline,
        frames: u32,
        emit: impl FnMut(MidiEvent),
        change: impl FnMut(SlotChange),
    ) -> Result<(), MidiError> {
        self.process_with_changes_and_clock(timeline, frames, emit, change, |_, _, _| {})
    }

    /// Reports the offset, musical beat and current BPM before each rendered segment.
    pub fn process_with_changes_and_clock(
        &mut self,
        timeline: &MidiTimeline,
        frames: u32,
        emit: impl FnMut(MidiEvent),
        change: impl FnMut(SlotChange),
        clock_changed: impl FnMut(u32, f64, f64),
    ) -> Result<(), MidiError> {
        if self.audio_enabled {
            return Err(MidiError::SessionAudioSink);
        }
        self.process_with_audio_segments(timeline, frames, emit, change, clock_changed, |_| {})
    }

    /// Renders scheduler segments and reports the source for each audio track.
    /// Audio slots must be prepared by the caller before using the audio-enabled player.
    pub fn process_with_audio_segments(
        &mut self,
        timeline: &MidiTimeline,
        frames: u32,
        emit: impl FnMut(MidiEvent),
        change: impl FnMut(SlotChange),
        mut clock_changed: impl FnMut(u32, f64, f64),
        mut audio: impl FnMut(SessionAudioSegment),
    ) -> Result<(), MidiError> {
        self.process_session(
            timeline,
            frames,
            emit,
            change,
            |clock| clock_changed(clock.frame_offset, clock.beat, clock.bpm),
            |segment, _| audio(segment),
        )
    }

    /// Say where the render calls of the next frames to process begin, from the one under way at
    /// the first of them. Otherwise a call begins with every process call.
    pub fn set_calls(&mut self, calls: &[u64]) {
        self.calls.clear();
        self.calls.extend(calls.iter().take(MAX_CALLS));
    }

    /// Render the exact Session clock and audio gain for each scheduled segment.
    pub fn process_session(
        &mut self,
        timeline: &MidiTimeline,
        frames: u32,
        emit: impl FnMut(MidiEvent),
        mut change: impl FnMut(SlotChange),
        clock_changed: impl FnMut(SessionClock),
        audio: impl FnMut(SessionAudioSegment, f32),
    ) -> Result<(), MidiError> {
        self.process_session_with_capture(
            timeline,
            frames,
            emit,
            |event, _| change(event),
            clock_changed,
            audio,
        )
    }

    /// Capture each launch's source state before another transition can supersede it.
    pub fn process_session_with_capture(
        &mut self,
        timeline: &MidiTimeline,
        frames: u32,
        mut emit: impl FnMut(MidiEvent),
        mut change: impl FnMut(SlotChange, Option<SlotCapture>),
        mut clock_changed: impl FnMut(SessionClock),
        mut audio: impl FnMut(SessionAudioSegment, f32),
    ) -> Result<(), MidiError> {
        self.ensure_timeline(timeline)?;
        let start = self.position;
        let end = start.saturating_add(u64::from(frames));
        if self.calls.is_empty() {
            self.calls.push(start);
        }
        let result = self.render(
            timeline,
            start..end,
            &mut emit,
            &mut change,
            ScheduleCallbacks {
                clock: &mut clock_changed,
                audio: &mut audio,
            },
        );
        self.calls.clear();
        if result.is_err() {
            let offset = (self.position - start) as u32;
            timeline.release_events(|event| {
                emit(MidiEvent {
                    frame_offset: offset,
                    ..event
                })
            });
            if self.audio_enabled {
                for track in &timeline.tracks {
                    if track.kind == TrackKind::Audio {
                        audio(
                            SessionAudioSegment {
                                frame_offset: offset,
                                frames: (end - self.position) as u32,
                                track: track.destination.track,
                                source: SessionAudioSource::Silence,
                            },
                            1.0,
                        );
                    }
                }
            }
            self.return_to_arrangement();
            self.reset = None;
            self.sources.fill(Source::Silence);
            self.chase.fill(false);
            self.articulation.clear();
            self.position = end;
        }
        result
    }

    fn render(
        &mut self,
        timeline: &MidiTimeline,
        range: std::ops::Range<u64>,
        emit: &mut dyn FnMut(MidiEvent),
        change: &mut dyn FnMut(SlotChange, Option<SlotCapture>),
        callbacks: ScheduleCallbacks<'_>,
    ) -> Result<(), MidiError> {
        let start = range.start;
        let end = range.end;
        if std::mem::take(&mut self.restore_articulation) {
            timeline.articulation_chase.restore(
                &timeline.arrangement,
                &mut self.articulation,
                start,
            )?;
        }
        while self.position < end {
            self.scratch.clear();
            self.changes.clear();
            let frame_offset = (self.position - start) as u32;
            let mut beat = self.beat();
            if let Some(reset) = self.reset.take() {
                for (index, track) in timeline.tracks.iter().enumerate() {
                    if matches!(reset, Reset::Return)
                        && matches!(self.sources[index], Source::Arrangement)
                    {
                        continue;
                    }
                    flush(track, self.position, &mut self.scratch)?;
                    self.record_slot_change(track, self.sources[index], None, frame_offset);
                    self.sources[index] = Source::Arrangement;
                    self.chase[index] = true;
                }
            }

            for (index, track) in timeline.tracks.iter().enumerate() {
                // A cleared slot no longer lists the channels whose voices we must release.
                let channels = std::mem::take(&mut self.edited_channels[index]);
                if channels != 0 {
                    flush_channels(track, channels, self.position, &mut self.scratch)?;
                }
            }

            let seam = std::mem::take(&mut self.arrangement_seam);
            if seam {
                self.articulation
                    .end_pass(|track| matches!(self.sources[track], Source::Arrangement));
                for (source, chase) in self.sources.iter().zip(&mut self.chase) {
                    *chase |= matches!(source, Source::Arrangement);
                }
            }

            for (index, track) in timeline.tracks.iter().enumerate() {
                if let Some(report) = self.return_tracks[index].take() {
                    let previous = self.sources[index];
                    self.change_source(index, track, None, beat, false, 1.0)?;
                    if report {
                        self.record_slot_change(track, previous, None, frame_offset);
                    }
                }
            }

            if self.pending_scene.is_none()
                && let Some(follow) = self.scene_follow.filter(|follow| self.is_due(follow.queue))
            {
                self.scene_follow = None;
                // The outgoing row can start or the playhead can land after that position.
                let from = if self.clock().frame(follow.queue, 0.0) < self.position {
                    beat
                } else {
                    follow.queue
                };
                self.schedule_scene(timeline, follow.scene, None, |player, quant| {
                    player.next_launch_beat(from, quant)
                })?;
                if let Some(boundary) = &mut self.pending_scene_clock {
                    boundary.follow_from = follow.due;
                }
            }
            if let Some(launch) = self.pending_scene.filter(|launch| self.is_due(launch.beat)) {
                self.launch_revision = self.launch_revision.wrapping_add(1);
                self.pending_scene = None;
                let active = Launch {
                    beat: self
                        .pending_scene_clock
                        .map_or(launch.beat, |boundary| boundary.follow_from),
                    ..launch
                };
                self.active_scene = Some(active);
                self.scene_follow = active.follow(timeline);
            }

            let mut started = None;
            if self.pending_scene.is_none()
                && let Some(clock) = self
                    .pending_scene_clock
                    .filter(|clock| self.is_due(clock.launch.beat))
            {
                self.pending_scene_clock = None;
                started = clock.apply_clock.then_some(clock.launch.scene);
            }

            for (index, track) in timeline.tracks.iter().enumerate() {
                if let Some(launch) =
                    self.launches[index].filter(|launch| self.is_due(launch.timing.beat))
                {
                    self.launch_revision = self.launch_revision.wrapping_add(1);
                    self.launches[index] = None;
                    let previous = self.sources[index];
                    self.change_source(
                        index,
                        track,
                        launch.slot,
                        launch.timing.beat,
                        // A take counts its beats from the start of the clip.
                        launch.origin != LaunchOrigin::Recording,
                        launch.gain,
                    )?;
                    self.record_slot_change(track, previous, None, frame_offset);
                    self.record_slot_change(
                        track,
                        self.sources[index],
                        Some(launch.timing.beat),
                        frame_offset,
                    );
                } else if self.launches[index].is_none()
                    && let Some(repeat) = self.repeats[index]
                    && self.is_due(repeat.beat)
                {
                    let previous = self.sources[index];
                    self.launch_revision = self.launch_revision.wrapping_add(1);
                    self.repeats[index] = Some(Repetition {
                        beat: repeat.beat + repeat.quantum,
                        ..repeat
                    });
                    self.change_source(
                        index,
                        track,
                        Some(repeat.slot),
                        repeat.beat,
                        false,
                        repeat.gain,
                    )?;
                    self.record_slot_change(track, previous, None, frame_offset);
                    self.record_slot_change(
                        track,
                        self.sources[index],
                        Some(repeat.beat),
                        frame_offset,
                    );
                } else if self.launches[index].is_none()
                    && self.repeats[index].is_none()
                    && let Source::Slot {
                        index: slot,
                        follow,
                        gain,
                        ..
                    } = self.sources[index]
                    && self.is_due(follow.due(&track.slots[slot], timeline.follow))
                {
                    let rules = track.slots[slot].rules;
                    let total = rules.weight_a + rules.weight_b;
                    let roll = step_rng(&mut self.rng) % 100;
                    let action = if total == 0 || roll * total < rules.weight_a * 100 {
                        rules.follow_a
                    } else {
                        rules.follow_b
                    };
                    if action == 0 {
                        if let Source::Slot { follow, .. } = &mut self.sources[index] {
                            *follow = FollowClock::new(beat);
                        }
                    } else {
                        let due = follow.due(&track.slots[slot], timeline.follow);
                        let follow_at = if self.clock().frame(due, 0.0) < self.position {
                            beat
                        } else {
                            due
                        };
                        let target = follow_target(track, slot, action, rules.jump, &mut self.rng);
                        let previous = self.sources[index];
                        self.change_source(index, track, target, follow_at, false, gain)?;
                        self.record_slot_change(track, previous, None, frame_offset);
                        self.record_slot_change(
                            track,
                            self.sources[index],
                            Some(follow_at),
                            frame_offset,
                        );
                    }
                }
            }

            // EngineSessionScenes.cpp 368-387 sets the tempo once the row has started.
            if let Some(scene) = started {
                let left = self.position;
                if self.apply_scene_clock(timeline, scene) {
                    for (index, track) in timeline.tracks.iter().enumerate() {
                        if matches!(self.sources[index], Source::Arrangement) {
                            flush(track, left, &mut self.scratch)?;
                            self.chase[index] = true;
                        }
                    }
                    self.articulation
                        .end_pass(|track| matches!(self.sources[track], Source::Arrangement));
                    self.arrangement_seam = false;
                    beat = self.beat();
                }
            }

            for (index, track) in timeline.tracks.iter().enumerate() {
                if let Source::Slot {
                    index: slot, start, ..
                } = self.sources[index]
                {
                    let slot = &track.slots[slot];
                    let end_beat = start + slot.length();
                    if !slot.looped() && self.is_due(end_beat) {
                        let previous = self.sources[index];
                        self.change_source(index, track, None, end_beat, false, 1.0)?;
                        self.record_slot_change(track, previous, None, frame_offset);
                    }
                }
            }

            let mut next = end.min(self.position.saturating_add(256));
            for launch in self
                .launches
                .iter()
                .flatten()
                .map(|launch| launch.timing)
                .chain(self.pending_scene)
                .chain(
                    self.pending_scene_clock
                        .filter(|_| self.pending_scene.is_none())
                        .map(|clock| clock.launch),
                )
                .chain(
                    self.scene_follow
                        .filter(|_| self.pending_scene.is_none())
                        .map(|follow| Launch {
                            scene: follow.scene,
                            beat: follow.queue,
                        }),
                )
            {
                next = next.min(self.next_frame(launch.beat));
            }
            for (index, track) in timeline.tracks.iter().enumerate() {
                if self.launches[index].is_none()
                    && let Some(repeat) = self.repeats[index]
                {
                    next = next.min(self.next_frame(repeat.beat));
                }
                if let Source::Slot {
                    index: slot,
                    start,
                    follow,
                    ..
                } = self.sources[index]
                {
                    let slot = &track.slots[slot];
                    if self.launches[index].is_none() && self.repeats[index].is_none() {
                        next = next.min(self.next_frame(follow.due(slot, timeline.follow)));
                    }
                    if !slot.looped() {
                        next = next.min(self.next_frame(start + slot.length()));
                    } else if track.kind == TrackKind::Audio {
                        let (_, boundary) =
                            Self::audio_cycle(&self.clock(), self.position, start, slot.length())?;
                        next = next.min(boundary);
                    }
                }
            }
            let clock = Clock::anchored(
                &self.tempo,
                self.sample_rate,
                self.anchor_sample,
                self.sample_phase,
                self.anchor_beat,
                self.scene_bpm,
            );
            // The clips of the song keep its own clock until a scene brings another tempo.
            let song = Clock::displaced(&self.tempo, self.sample_rate, self.sample_phase);
            let song = if self.scene_bpm.is_none() {
                &song
            } else {
                &clock
            };
            let window = self.position..next;
            let mut sink = Sink::play(&mut self.scratch, MAX_BLOCK_EVENTS, window, &self.calls);
            if let Some(seam) = self.indexed_seam.take() {
                for release in timeline.articulation_chase.seam(seam) {
                    sink.put(self.position, release)?;
                }
            }
            for (index, track) in timeline.tracks.iter().enumerate() {
                let chase = std::mem::take(&mut self.chase[index]);
                match self.sources[index] {
                    Source::Silence => {}
                    Source::Arrangement => {
                        if !seam {
                            track.schedule_loop_resets(song, &mut sink)?;
                        }
                        if chase
                            && track.arrangements.iter().any(|clip| {
                                clip.active && clip.start <= beat && beat < clip.start + clip.length
                            })
                        {
                            for action in timeline.articulation_chase.latch(
                                &timeline.arrangement,
                                index,
                                self.position,
                            ) {
                                sink.put_articulation(
                                    self.position,
                                    action.event,
                                    action.articulation,
                                )?;
                            }
                        }
                        for clip in &track.arrangements {
                            clip.schedule(
                                track.destination,
                                song,
                                Placement::Arrangement,
                                chase,
                                timeline.seed,
                                &mut sink,
                            )?;
                        }
                    }
                    Source::Slot {
                        index, start, gain, ..
                    } => {
                        if let Some(clip) = track.slots[index].midi() {
                            clip.schedule(
                                track.destination,
                                &clock,
                                Placement::Session { start, gain },
                                chase,
                                timeline.seed,
                                &mut sink,
                            )?;
                        }
                    }
                }
            }
            self.scratch.sort_unstable_by_key(|entry| entry.key());
            if timeline.has_articulations || self.articulation.has_holds() {
                self.articulation
                    .filter(&mut self.scratch, self.position..next)?;
            }
            (callbacks.clock)(SessionClock {
                frame_offset,
                beat: self.beat(),
                bpm: self.bpm(),
                meter: self.scene_meter,
            });
            if self.audio_enabled {
                self.report_audio(
                    timeline,
                    frame_offset,
                    (next - self.position) as u32,
                    callbacks.audio,
                )?;
            }
            for &(event, capture) in &self.changes {
                change(event, capture);
            }
            for entry in &self.scratch {
                emit(MidiEvent {
                    frame_offset: (entry.frame - start) as u32,
                    ..entry.event
                });
            }
            self.position = next;
        }
        // Requests at the rendered block's right edge are no longer cancellable. Their
        // frame-zero DSP events are still emitted by the next nonempty block.
        let clock = Clock::anchored(
            &self.tempo,
            self.sample_rate,
            self.anchor_sample,
            self.sample_phase,
            self.anchor_beat,
            self.scene_bpm,
        );
        for request in self.launches.iter_mut().flatten() {
            if !request.committed && clock.frame(request.timing.beat, 0.0) <= end {
                self.launch_revision = self.launch_revision.wrapping_add(1);
                request.committed = true;
            }
        }
        Ok(())
    }

    /// Set the scene's meter and tempo, and return whether the playhead's beat moved. Like a tempo
    /// edit, a scene's tempo keeps the playhead's sample, or its beat over a held Tempo lane.
    fn apply_scene_clock(&mut self, timeline: &MidiTimeline, index: usize) -> bool {
        let scene = timeline.scenes[index];
        if scene.bpm.is_some() || scene.meter.is_some() {
            self.scene_clock_change = Some(SceneClockChange {
                scene: index,
                bpm: scene.bpm,
                meter: scene.meter,
            });
        }
        if let Some(meter) = scene.meter {
            self.scene_meter = Some(meter);
        }
        let Some(bpm) = scene
            .bpm
            .filter(|&bpm| !timeline.fixed_tempo && self.scene_bpm != Some(bpm))
        else {
            return false;
        };
        let before = self.beat();
        self.scene_bpm = Some(bpm);
        if self.tempo_held {
            self.anchor_beat = before;
            self.anchor_sample = self.position as f64 + self.sample_phase;
            return false;
        }
        self.anchor_beat = 0.0;
        self.anchor_sample = 0.0;
        self.follow_playhead(before)
    }

    /// Carry the playing slots and waiting launches to the beat that a new tempo gives the playhead.
    /// A scene follow stays on the transport beat that it was given (EngineSessionScenes.cpp 423).
    fn follow_playhead(&mut self, before: f64) -> bool {
        let beat = self.beat();
        let moved = (beat - before).abs() > SAME_BEAT;
        if moved {
            self.shift_slots(beat - before);
            self.requantize_launches(beat, beat - before);
        }
        moved
    }

    fn record_slot_change(
        &mut self,
        track: &Track,
        source: Source,
        launched_at: Option<f64>,
        frame_offset: u32,
    ) {
        if let Source::Slot {
            index, start, gain, ..
        } = source
        {
            let capture = launched_at.map(|beat| SlotCapture::new((beat - start).max(0.0), gain));
            self.changes.push((
                SlotChange {
                    track: track.destination.track,
                    scene: track.slots[index].scene,
                    frame_offset,
                    started: capture.is_some(),
                },
                capture,
            ));
        }
    }

    fn ensure_timeline(&self, timeline: &MidiTimeline) -> Result<(), MidiError> {
        if self.timeline_identity != timeline.identity {
            return Err(MidiError::Field("player timeline"));
        }
        Ok(())
    }

    fn launch_beat(&self, beat: f64, quantum: f64) -> f64 {
        if quantum > 0.0 {
            let nearest = (beat / quantum).round() * quantum;
            if self.clock().frame(nearest, 0.0) == self.position {
                return nearest;
            }
        }
        quantize(beat, quantum)
    }

    /// The first boundary after `beat`. One that lies on it has already passed.
    fn next_launch_beat(&self, beat: f64, quantum: f64) -> f64 {
        let boundary = self.launch_beat(beat, quantum);
        if self.clock().frame(boundary, 0.0) <= self.position {
            boundary + quantum
        } else {
            boundary
        }
    }

    fn is_due(&self, beat: f64) -> bool {
        beat.is_finite() && self.clock().frame(beat, 0.0) <= self.position
    }

    fn next_frame(&self, beat: f64) -> u64 {
        if beat.is_finite() {
            self.clock()
                .frame(beat, 0.0)
                .max(self.position.saturating_add(1))
        } else {
            u64::MAX
        }
    }

    fn change_source(
        &mut self,
        index: usize,
        track: &Track,
        slot: Option<usize>,
        beat: f64,
        allow_legato: bool,
        gain: f32,
    ) -> Result<(), MidiError> {
        if slot.is_none() && !matches!(self.sources[index], Source::Slot { .. }) {
            return Ok(());
        }
        flush(track, self.position, &mut self.scratch)?;
        self.chase[index] = true;
        self.sources[index] = if let Some(slot) = slot {
            let content = &track.slots[slot];
            let rules = content.rules;
            let phase = if allow_legato
                && rules.legato
                && let Source::Slot { start, .. } = self.sources[index]
            {
                (beat - start).rem_euclid(content.length().max(0.000_001))
            } else {
                0.0
            };
            Source::Slot {
                index: slot,
                start: beat - phase,
                launched: beat,
                follow: FollowClock::new(beat),
                gain,
            }
        } else if self.arrangement_running {
            Source::Arrangement
        } else {
            Source::Silence
        };
        Ok(())
    }

    fn audio_cycle(
        clock: &Clock<'_>,
        position: u64,
        start: f64,
        length: f64,
    ) -> Result<(f64, u64), MidiError> {
        let cycle = ((clock.beat(position as f64) - start) / length)
            .floor()
            .max(0.0);
        let mut from = cycle.mul_add(length, start);
        let mut next = clock.frame((cycle + 1.0).mul_add(length, start), 0.0);
        if next <= position {
            from = (cycle + 1.0).mul_add(length, start);
            next = clock.frame((cycle + 2.0).mul_add(length, start), 0.0);
        }
        if next <= position {
            return Err(MidiError::Density);
        }
        Ok((from, next))
    }

    fn report_audio(
        &self,
        timeline: &MidiTimeline,
        frame_offset: u32,
        frames: u32,
        emit: &mut dyn FnMut(SessionAudioSegment, f32),
    ) -> Result<(), MidiError> {
        let clock = self.clock();
        let beat = self.beat();
        for (track_index, track) in timeline.tracks.iter().enumerate() {
            if track.kind != TrackKind::Audio {
                continue;
            }
            let (source, gain) = match self.sources[track_index] {
                Source::Arrangement => (SessionAudioSource::Arrangement, 1.0),
                Source::Silence => (SessionAudioSource::Silence, 1.0),
                Source::Slot {
                    index, start, gain, ..
                } => {
                    let slot = &track.slots[index];
                    let from = if slot.looped() {
                        Self::audio_cycle(&clock, self.position, start, slot.length())?.0
                    } else {
                        start
                    };
                    (
                        SessionAudioSource::Slot {
                            scene: slot.scene,
                            local_frame: clock.frames_since(from, self.position),
                            local_beat: (beat - from).max(0.0),
                        },
                        gain,
                    )
                }
            };
            emit(
                SessionAudioSegment {
                    frame_offset,
                    frames,
                    track: track_index,
                    source,
                },
                gain,
            );
        }
        Ok(())
    }
}

struct ScheduleCallbacks<'a> {
    clock: &'a mut dyn FnMut(SessionClock),
    audio: &'a mut dyn FnMut(SessionAudioSegment, f32),
}

fn flush(track: &Track, frame: u64, output: &mut Vec<Scheduled>) -> Result<(), MidiError> {
    flush_channels(track, track.channels, frame, output)
}

fn flush_channels(
    track: &Track,
    channels: u16,
    frame: u64,
    output: &mut Vec<Scheduled>,
) -> Result<(), MidiError> {
    let mut sink = Sink::play(
        output,
        MAX_BLOCK_EVENTS,
        frame..frame.saturating_add(1),
        &[],
    );
    let mut result = Ok(());
    track.release_events(channels, |event| {
        if result.is_ok() {
            result = sink.put(frame, event);
        }
    });
    result
}

fn slot_index(track: &Track, scene: usize) -> Option<usize> {
    track
        .slots
        .binary_search_by_key(&scene, |slot| slot.scene)
        .ok()
}

fn follow_length(content: &crate::Slot) -> f64 {
    let rules = content.rules;
    if rules.follow_beats > 0.0 {
        rules.follow_beats
    } else if content.length() > 0.0 {
        content.length()
    } else {
        4.0
    }
}

fn follow_target(
    track: &Track,
    slot: usize,
    action: u8,
    jump: usize,
    rng: &mut u32,
) -> Option<usize> {
    let count = track.slots.len();
    match action {
        1 => None,
        2 => Some(slot),
        3 => Some((slot + count - 1) % count),
        4 => Some((slot + 1) % count),
        5 => Some(0),
        6 => Some(count - 1),
        7 => Some(step_rng(rng) as usize % count),
        8 if count > 1 => {
            let chosen = step_rng(rng) as usize % (count - 1);
            Some(chosen + usize::from(chosen >= slot))
        }
        9 => slot_index(track, jump),
        _ => Some(slot),
    }
}

/// Rounding left by converting a kept beat to samples and back.
const SAME_BEAT: f64 = 1e-9;

fn quantize(beat: f64, quantum: f64) -> f64 {
    if quantum <= 0.0 || beat <= 1e-9 {
        beat
    } else {
        (beat / quantum - 1e-9).ceil() * quantum
    }
}

fn step_rng(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}
