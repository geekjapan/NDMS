// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{MidiError, RecordingBoundary};
pub use ndms_midi::{SceneClockChange, SessionClock, SessionMeter, SlotCapture};
use thiserror::Error;

use crate::{Renderer, TrackSource};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum SceneError {
    #[error("MIDI Session playback is unavailable for this graph")]
    Unavailable,
    #[error("scene {0} does not exist")]
    InvalidScene(usize),
    #[error("track {0} does not support MIDI Session slots")]
    InvalidTrack(usize),
    #[error("Session launch is incompatible with the current routing or transport clock")]
    IncompatibleClock,
    #[error("Session launch velocity must be finite")]
    InvalidVelocity,
    #[error("the Session recording boundary has passed")]
    RecordingBoundaryMissed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionTransition {
    pub track: usize,
    pub scene: usize,
    pub frame: u64,
    pub started: bool,
    pub capture: Option<SlotCapture>,
}

/// Observe the changes applied by the Session clock, including automatic scene follows.
pub trait SessionObserver {
    fn transition(&mut self, change: SessionTransition);
    fn tempo(&mut self, frame: u64, beat: f64, bpm: f64);
    fn wrapped(&mut self, _end: u64, _landing: u64) {}
}

impl<F: FnMut(SessionTransition)> SessionObserver for F {
    fn transition(&mut self, change: SessionTransition) {
        self(change);
    }

    fn tempo(&mut self, _frame: u64, _beat: f64, _bpm: f64) {}
}

#[derive(Clone, Copy)]
enum ReplacementVoices {
    Leave,
    Chase,
    HostedAttach { playing: bool },
}

impl Renderer {
    pub fn arrangement_active(&self) -> bool {
        self.arrangement_running
    }

    /// Begin Session-only playback, including while recording the first empty audio slot.
    pub fn set_session_only(&mut self) {
        self.set_session_only_with_session_changes(|_| {});
    }

    pub fn set_session_only_with_session_changes(&mut self, emit: impl FnMut(SessionTransition)) {
        if let Some(midi) = &mut self.midi {
            midi.emit_stops(self.position, self.tracks.len(), emit);
        }
        self.reset_instruments(self.position);
        if let Some(midi) = &mut self.midi {
            midi.start_session_only(self.position);
        }
        self.arrangement_running = false;
    }

    pub fn queue_scene(&mut self, scene: usize) -> Result<u64, SceneError> {
        self.queue_scene_with_arrangement(scene, true)
    }

    pub fn queue_scene_with_arrangement(
        &mut self,
        scene: usize,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        self.scene_readiness()?;
        let scheduled = self
            .midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .queue_scene(self.position, scene, arrangement_running)?;
        self.arrangement_running &= arrangement_running;
        Ok(scheduled)
    }

    pub fn queue_landing_scene(
        &mut self,
        scene: usize,
        quantum: Option<f64>,
    ) -> Result<u64, SceneError> {
        self.scene_readiness()?;
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .queue_landing_scene(self.position, scene, quantum)
    }

    pub fn queue_empty_recording(
        &mut self,
        track: usize,
        scene: usize,
        immediate: bool,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        let boundary = if immediate {
            RecordingBoundary::Immediate
        } else {
            RecordingBoundary::Next
        };
        self.queue_recording(track, scene, boundary, arrangement_running)
    }

    /// Validate every lane before changing the shared Session clock or pending launches.
    pub fn queue_recording_slots(
        &mut self,
        slots: impl Iterator<Item = (usize, usize)> + Clone,
        frame: Option<u64>,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        let midi = self.midi.as_ref().ok_or(SceneError::Unavailable)?;
        for (track, scene) in slots.clone() {
            self.validate_slot_track(track)?;
            midi.player
                .validate_slot_target(&midi.timeline, track, Some(scene))
                .map_err(scene_error)?;
        }
        let boundary = frame.map_or(RecordingBoundary::Immediate, RecordingBoundary::Reserved);
        let mut scheduled = None;
        for (track, scene) in slots {
            // All lanes use the same clock. A missed frame rejects the first launch.
            scheduled = Some(self.queue_recording(track, scene, boundary, arrangement_running)?);
        }
        scheduled.ok_or(SceneError::Unavailable)
    }

    pub fn queue_reserved_recording(
        &mut self,
        track: usize,
        scene: usize,
        frame: u64,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        self.queue_recording(
            track,
            scene,
            RecordingBoundary::Reserved(frame),
            arrangement_running,
        )
    }

    fn queue_recording(
        &mut self,
        track: usize,
        scene: usize,
        boundary: RecordingBoundary,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        self.validate_slot_track(track)?;
        let seam = self
            .loop_window
            .as_ref()
            .filter(|_| self.loop_armed)
            .map(|window| window.end_frame(self.tempo.sample_phase()));
        let scheduled = self
            .midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .queue_empty_recording(
                self.position,
                track,
                scene,
                boundary,
                arrangement_running,
                seam,
            )?;
        self.arrangement_running &= arrangement_running;
        Ok(scheduled)
    }

    pub fn queue_slot_immediate(&mut self, track: usize, scene: usize) -> Result<u64, SceneError> {
        self.validate_slot_track(track)?;
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .queue_slot_immediate(self.position, track, scene)
    }

    pub fn queue_slot_relaunch(&mut self, track: usize, scene: usize) -> Result<u64, SceneError> {
        self.validate_slot_track(track)?;
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .queue_slot_relaunch(self.position, track, scene)
    }

    pub fn cancel_scene(&mut self) -> bool {
        self.midi
            .as_mut()
            .is_some_and(|midi| midi.player.cancel_scene())
    }

    pub fn cancel_scene_row(&mut self, scene: usize) -> bool {
        self.midi
            .as_mut()
            .is_some_and(|midi| midi.player.cancel_scene_row(scene))
    }

    pub fn scene_queued(&self, scene: usize) -> bool {
        self.midi
            .as_ref()
            .is_some_and(|midi| midi.player.scene_queued(scene))
    }

    pub fn return_to_arrangement(&mut self) {
        self.return_to_arrangement_with_session_changes(|_| {});
    }

    pub fn return_to_arrangement_with_session_changes(
        &mut self,
        emit: impl FnMut(SessionTransition),
    ) {
        self.arrangement_running = true;
        if let Some(midi) = &mut self.midi
            && midi.uses_player()
        {
            midi.emit_stops(self.position, self.tracks.len(), emit);
            midi.player.return_to_arrangement();
        }
    }

    /// Return this track at the next render boundary, without launch quantization.
    pub fn return_track_to_arrangement(&mut self, track: usize) -> Result<(), SceneError> {
        self.validate_slot_track(track)?;
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .return_track_to_arrangement(track, true)?;
        Ok(())
    }

    /// Report the immediate stop at the current frame, including while the endpoint is paused.
    pub fn return_track_to_arrangement_with_session_changes(
        &mut self,
        track: usize,
        mut emit: impl FnMut(SessionTransition),
    ) -> Result<(), SceneError> {
        self.validate_slot_track(track)?;
        if let Some(scene) = self
            .midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .return_track_to_arrangement(track, false)?
        {
            emit(SessionTransition {
                track,
                scene,
                frame: self.position,
                started: false,
                capture: None,
            });
        }
        Ok(())
    }

    pub fn active_slot_position(&self, track: usize) -> Option<f64> {
        self.midi.as_ref()?.active_slot_position(track)
    }

    /// Read the current slot's capture phase and launch gain at a renderer frame.
    pub fn active_slot_capture(&self, track: usize, frame: u64) -> Option<(usize, f64, f32)> {
        self.midi.as_ref()?.active_slot_capture(track, frame)
    }

    pub fn launch_revision(&self) -> u64 {
        self.midi
            .as_ref()
            .map_or(0, |midi| midi.player.launch_revision())
    }

    pub fn queued_slot(&self, track: usize) -> Option<(usize, bool)> {
        self.midi.as_ref()?.player.queued_slot(track)
    }

    pub fn cancellable_scene(&self) -> Option<usize> {
        self.midi.as_ref()?.player.cancellable_scene()
    }

    pub fn pending_scene(&self) -> Option<usize> {
        self.midi.as_ref()?.player.pending_scene()
    }

    pub fn pending_scene_frame(&self) -> Option<u64> {
        self.midi.as_ref()?.player.pending_scene_frame()
    }

    pub fn pending_scene_launch_beat(&self) -> Option<f64> {
        self.midi.as_ref()?.player.pending_scene_launch_beat()
    }

    pub fn active_scene(&self) -> Option<usize> {
        self.midi.as_ref()?.player.active_scene()
    }

    /// Whether the prepared renderer can schedule individual Session slots.
    pub fn session_available(&self) -> bool {
        !self.faulted && self.midi.is_some()
    }

    /// Whether the prepared renderer can schedule a whole scene.
    pub fn scene_readiness(&self) -> Result<(), SceneError> {
        if self.faulted {
            return Err(SceneError::Unavailable);
        }
        if self.session_clock_conflict {
            return Err(SceneError::IncompatibleClock);
        }
        self.midi
            .as_ref()
            .map(|_| ())
            .ok_or(SceneError::Unavailable)
    }

    pub fn session_audio_available(&self) -> bool {
        self.session_audio.is_some() && !self.faulted
    }

    pub fn session_track_count(&self) -> usize {
        self.tracks.len()
    }

    pub fn queue_slot(&mut self, track: usize, scene: usize) -> Result<u64, SceneError> {
        self.queue_slot_with_arrangement(track, scene, true)
    }

    pub fn queue_slot_with_arrangement(
        &mut self,
        track: usize,
        scene: usize,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        self.queue_slot_with_velocity(track, scene, 1.0, arrangement_running)
    }

    pub fn queue_slot_with_velocity(
        &mut self,
        track: usize,
        scene: usize,
        velocity: f32,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        if !velocity.is_finite() {
            return Err(SceneError::InvalidVelocity);
        }
        self.validate_slot_track(track)?;
        let scheduled = self
            .midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .queue_slot(self.position, track, scene, velocity, arrangement_running)?;
        self.arrangement_running &= arrangement_running;
        Ok(scheduled)
    }

    /// Queue every playable group descendant at this callback boundary.
    /// Validate all targets before changing the Session clock or any launch.
    pub fn queue_slot_group(
        &mut self,
        group: usize,
        scene: usize,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        self.validate_slot_group(group, Some(scene))?;
        let midi = self.midi.as_mut().ok_or(SceneError::Unavailable)?;
        let mut first = u64::MAX;
        for &track in self.mixer.group_descendants(group) {
            if midi.timeline.group_slot_target(track) {
                let at = midi.queue_slot(self.position, track, scene, 1.0, arrangement_running)?;
                first = first.min(at);
            }
        }
        self.arrangement_running &= arrangement_running;
        Ok(first)
    }

    pub fn stop_slot_group(&mut self, group: usize, playing: bool) -> Result<u64, SceneError> {
        self.validate_slot_group(group, None)?;
        let midi = self.midi.as_mut().ok_or(SceneError::Unavailable)?;
        // A no-op stop must not establish an Arrangement clock ahead of a Session-only launch.
        if !playing && !midi.player.has_active_or_pending_slots() {
            return Ok(self.position);
        }
        let mut first = u64::MAX;
        for &track in self.mixer.group_descendants(group) {
            if midi.timeline.group_slot_target(track) {
                first = first.min(midi.stop_slot(self.position, track)?);
            }
        }
        Ok(first)
    }

    fn validate_slot_group(&self, group: usize, scene: Option<usize>) -> Result<(), SceneError> {
        let midi = self.midi.as_ref().ok_or(SceneError::Unavailable)?;
        let mut found = false;
        for &track in self.mixer.group_descendants(group) {
            if midi.timeline.group_slot_target(track) {
                self.validate_slot_track(track)?;
                midi.player
                    .validate_slot_target(&midi.timeline, track, scene)
                    .map_err(scene_error)?;
                found = true;
            }
        }
        found.then_some(()).ok_or(SceneError::InvalidTrack(group))
    }

    pub fn release_slot(&mut self, track: usize, scene: usize) -> Result<Option<u64>, SceneError> {
        self.validate_slot_track(track)?;
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .release_slot(track, scene)
    }

    pub fn stop_slot(&mut self, track: usize) -> Result<u64, SceneError> {
        self.stop_slot_with_transport(track, true)
    }

    pub fn stop_slot_with_transport(
        &mut self,
        track: usize,
        playing: bool,
    ) -> Result<u64, SceneError> {
        self.validate_slot_track(track)?;
        let midi = self.midi.as_mut().ok_or(SceneError::Unavailable)?;
        // As for a group stop, leave the clock unselected until the first launch.
        if !playing && !midi.player.has_active_or_pending_slots() {
            return Ok(self.position);
        }
        midi.stop_slot(self.position, track)
    }

    /// Stop only slots of this scene on the persisted global launch grid.
    pub fn stop_scene(&mut self, scene: usize) -> Result<Option<u64>, SceneError> {
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .stop_scene(scene)
    }

    /// Quantize all active stops and cancel future launches and scene follow.
    pub fn stop_all_session(&mut self) -> Result<Option<u64>, SceneError> {
        self.midi
            .as_mut()
            .ok_or(SceneError::Unavailable)?
            .stop_all_session()
    }

    fn validate_slot_track(&self, track: usize) -> Result<(), SceneError> {
        if self.faulted {
            return Err(SceneError::Unavailable);
        }
        match self.tracks.get(track) {
            Some(TrackSource::Instrument(_)) => {}
            Some(TrackSource::Clips(_)) if self.session_audio_available() => {}
            _ => return Err(SceneError::InvalidTrack(track)),
        }
        Ok(())
    }

    pub fn cancel_slot(&mut self, track: usize) -> bool {
        let Some(midi) = &mut self.midi else {
            return false;
        };
        midi.player.cancel_slot(track)
    }

    /// Withdraw queued launches on this track or its group descendants for the named row.
    pub fn cancel_slot_if_pending(&mut self, track: usize, scene: usize) -> bool {
        let tracks =
            std::iter::once(track).chain(self.mixer.group_descendants(track).iter().copied());
        self.midi
            .as_mut()
            .is_some_and(|midi| midi.player.cancel_slots_if_pending(scene, tracks))
    }

    pub fn has_active_or_pending_slots(&self) -> bool {
        self.midi
            .as_ref()
            .is_some_and(|midi| midi.uses_player() && midi.player.has_active_or_pending_slots())
    }

    pub fn pending_slot(&self, track: usize) -> Option<usize> {
        self.midi.as_ref()?.player.pending_slot(track)
    }

    pub fn active_slot(&self, track: usize) -> Option<usize> {
        self.midi.as_ref()?.active_slot(track)
    }

    pub fn session_beat(&self) -> f64 {
        if let Some(midi) = &self.midi
            && midi.uses_player()
        {
            return midi.player.beat();
        }
        self.tempo.frame_to_beat(self.position, self.sample_rate)
    }

    /// Carry insert tails and compensation across a gate update with unchanged routing and inserts.
    pub fn continue_gate_audio(&mut self, previous: &mut Self) {
        if self.sample_rate == previous.sample_rate && self.position == previous.position {
            self.mixer.continue_from(&mut previous.mixer, Some, Some);
            self.continue_insert_audio(previous);
        }
    }

    /// Keep MIDI processors and routed ownership after rebinding a Session. Track order,
    /// instruments and MIDI routing must match. A routing edit also keeps native voices.
    pub fn continue_session_wires(&mut self, previous: &mut Self, keep_native_voices: bool) {
        if self.sample_rate != previous.sample_rate
            || self.position != previous.position
            || self.tracks.len() != previous.tracks.len()
        {
            return;
        }
        self.continue_session_wires_at_beat(previous, keep_native_voices, ReplacementVoices::Leave);
    }

    fn continue_session_wires_at_beat(
        &mut self,
        previous: &mut Self,
        keep_native_voices: bool,
        replacement: ReplacementVoices,
    ) {
        use crate::rack::TrackInstrument;

        let hosted_attach = matches!(replacement, ReplacementVoices::HostedAttach { .. });
        let fade_displaced = matches!(
            replacement,
            ReplacementVoices::HostedAttach { playing: true }
        );
        let chase_replacement_voices = matches!(
            replacement,
            ReplacementVoices::Chase | ReplacementVoices::HostedAttach { playing: true }
        );
        for (track, (next, old)) in self.tracks.iter_mut().zip(&mut previous.tracks).enumerate() {
            let (TrackSource::Instrument(next), TrackSource::Instrument(old)) = (next, old) else {
                continue;
            };
            let same_external_route = match (&next.instrument, &old.instrument) {
                (
                    TrackInstrument::ExternalMidi(Some(next)),
                    TrackInstrument::ExternalMidi(Some(old)),
                ) => next
                    .route_identity()
                    .is_some_and(|route| old.route_identity() == Some(route)),
                _ => false,
            };
            let native_chain = next.chain.is_native() && old.chain.is_native();
            let replaces_custom = hosted_attach && next.instrument.replaces_custom(&old.instrument);
            let continued_voice = same_external_route
                || if hosted_attach {
                    next.instrument
                        .continue_hosted_attachment(&mut old.instrument, fade_displaced)
                } else {
                    keep_native_voices
                        && native_chain
                        && next.instrument.continue_unchanged(&mut old.instrument)
                };
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            let joins_from_loading = hosted_attach
                && !continued_voice
                && old.bypassed
                && !next.bypassed
                && old.loading_midi.is_some()
                && matches!(next.instrument, TrackInstrument::Hosted(_));
            #[cfg(not(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            )))]
            let joins_from_loading = false;
            if hosted_attach && (continued_voice || joins_from_loading || replaces_custom) {
                next.chain.continue_hosted_attachment(&mut old.chain);
                std::mem::swap(&mut next.loading_midi, &mut old.loading_midi);
            } else if native_chain && (continued_voice || !chase_replacement_voices) {
                next.chain.continue_midi_routing_from(&mut old.chain);
            }
            if continued_voice || joins_from_loading || replaces_custom {
                // Keep the wire's accepted presses and their later release ownership.
                std::mem::swap(&mut next.wire, &mut old.wire);
                if let (Some(midi), Some(previous_midi)) = (&mut self.midi, &mut previous.midi) {
                    if replaces_custom {
                        midi.continue_replaced_track_notes(previous_midi, track);
                    } else {
                        midi.continue_track_notes(previous_midi, track);
                    }
                }
            } else if chase_replacement_voices && let Some(midi) = &mut self.midi {
                if hosted_attach {
                    midi.chase_replacement_track(track, self.position, self.tempo.sample_phase());
                } else {
                    midi.player.chase_track(track);
                }
            }
        }
    }

    /// Check the Session and worker bindings before changing either renderer.
    pub fn can_continue_hosted_attach_from(
        &self,
        previous: &Self,
        restored_preview: Option<&crate::MidiPreview>,
    ) -> bool {
        if self.sample_rate != previous.sample_rate || self.tracks.len() != previous.tracks.len() {
            return false;
        }
        if !self.effects.can_attach_hosted_from(&previous.effects) {
            return false;
        }
        if !self
            .tracks
            .iter()
            .zip(&previous.tracks)
            .all(|(next, old)| match (next, old) {
                (TrackSource::Instrument(next), TrackSource::Instrument(old)) => {
                    next.instrument.can_attach_hosted_from(&old.instrument)
                }
                _ => std::mem::discriminant(next) == std::mem::discriminant(old),
            })
        {
            return false;
        }
        match (&self.midi, &previous.midi) {
            (Some(next), Some(old)) => next.can_continue_hosted_attach_from(
                old,
                restored_preview.and_then(crate::MidiPreview::midi_schedule),
            ),
            (None, None) => true,
            _ => false,
        }
    }

    /// Continue a same-stamp graph that attaches prepared hosted or approved custom devices.
    pub fn continue_hosted_attach_from(&mut self, previous: &mut Self, playing: bool) -> bool {
        if !self.can_continue_hosted_attach_from(previous, None) {
            return false;
        }
        self.set_sample_phase(previous.tempo.sample_phase());
        if let (Some(next), Some(old)) = (&mut self.midi, &mut previous.midi) {
            if !old.uses_player() {
                next.continue_unchanged_schedule(old);
            } else if !next.continue_session_from(old) {
                return false;
            }
        }
        self.continue_playhead_from(previous);
        self.continue_live_preview(previous);
        if playing {
            self.effects.fade_in_custom_approvals(&mut previous.effects);
        }
        self.continue_gate_audio(previous);
        self.effects
            .midi_keys
            .continue_matching_layout(&mut previous.effects.midi_keys);
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        self.effects.continue_hosted_from(&mut previous.effects);
        self.continue_session_wires_at_beat(
            previous,
            true,
            ReplacementVoices::HostedAttach { playing },
        );
        true
    }

    /// Return one custom DSP runtime for retirement and whether any active fades were visited.
    pub fn take_retired_custom_fade(&mut self, playing: bool) -> (Option<Box<dyn Send>>, bool) {
        let mut pending = false;
        let runtime = self
            .effects
            .take_retired_custom_fade(playing, &mut pending)
            .or_else(|| {
                self.tracks.iter_mut().find_map(|track| match track {
                    TrackSource::Instrument(track) => track
                        .instrument
                        .take_retired_custom_fade(playing, &mut pending),
                    _ => None,
                })
            });
        (runtime, pending)
    }

    /// Rebind an External MIDI cable edit on the same track layout and sample clock.
    pub fn continue_external_routes_from(&mut self, previous: &mut Self) -> bool {
        use crate::rack::TrackInstrument;

        if self.sample_rate != previous.sample_rate
            || self.tracks.len() != previous.tracks.len()
            || self.tracks.iter().chain(&previous.tracks).any(|track| {
                matches!(track, TrackSource::Instrument(source)
                if !source.chain.is_native()
                    || !match &source.instrument {
                        TrackInstrument::Leaf(leaf) => leaf.can_continue_midi_routing(),
                        TrackInstrument::ExternalMidi(_) => true,
                        _ => false,
                    })
            })
        {
            return false;
        }
        let (Some(next_midi), Some(old_midi)) = (&mut self.midi, &mut previous.midi) else {
            return false;
        };
        if !next_midi.continue_external_routes(old_midi, &previous.tracks) {
            return false;
        }
        self.position = previous.position;
        self.loop_armed = previous.loop_armed;
        self.loop_fade.continue_from(&previous.loop_fade);
        self.arrangement_running = previous.arrangement_running;
        std::mem::swap(&mut self.metronome, &mut previous.metronome);
        self.continue_live_preview(previous);
        for (track, (next, old)) in self.tracks.iter_mut().zip(&mut previous.tracks).enumerate() {
            if let (TrackSource::Instrument(next), TrackSource::Instrument(old)) = (next, old) {
                next.chain.continue_midi_routing_from(&mut old.chain);
                if let (TrackInstrument::Leaf(next), TrackInstrument::Leaf(old)) =
                    (&mut next.instrument, &mut old.instrument)
                {
                    next.continue_midi_routing_from(old);
                }
                std::mem::swap(&mut next.wire, &mut old.wire);
                if let (Some(next_midi), Some(old_midi)) = (&mut self.midi, &mut previous.midi) {
                    if matches!(next.instrument, TrackInstrument::ExternalMidi(_))
                        && let Some(wire) = &mut next.wire
                    {
                        next_midi.stage_local_expression(old_midi, track, wire);
                    }
                    next_midi
                        .live
                        .continue_observation_from(&mut old_midi.live, (track, track));
                }
            }
        }
        true
    }

    /// A routing edit leaves the schedule intact. Arrangement playback from zero uses
    /// indexed events, so there is no Session player to rebind or chase in that case.
    pub fn continue_routing_from(&mut self, previous: &mut Self) -> bool {
        use crate::rack::TrackInstrument;

        if self.sample_rate != previous.sample_rate || self.tracks.len() != previous.tracks.len() {
            return false;
        }
        let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) else {
            return false;
        };
        if old.uses_player() {
            if !self.continue_session_from(previous) {
                return false;
            }
        } else {
            // An indexed schedule has no note chase. Non-transferable voices need a seek.
            if self.tracks.iter().chain(&previous.tracks).any(|track| {
                matches!(track,TrackSource::Instrument(source)
                if !source.chain.is_native() || match &source.instrument {
                    TrackInstrument::Leaf(leaf) => !leaf.can_continue_midi_routing(),
                    TrackInstrument::ExternalMidi(_) => false,
                    instrument => !instrument.is_native(),
                })
            }) {
                return false;
            }
            midi.continue_unchanged_schedule(old);
            self.continue_playhead_from(previous);
        }
        self.continue_live_preview(previous);
        true
    }

    /// Keep Session sources and Strata playback while the Arrangement adopts a new tempo map.
    pub fn continue_strata_tempo_from(
        &mut self,
        previous: &mut Self,
        effect: crate::EffectId,
    ) -> bool {
        if self.sample_rate != previous.sample_rate
            || !self.has_strata(effect)
            || !previous.has_strata(effect)
        {
            return false;
        }

        self.continue_session_tempo_from(previous);
        self.effects.continue_all_strata(&mut previous.effects);
        true
    }

    /// Adopt the new Arrangement clock at the outgoing playhead and carry compatible
    /// Session launches across the change, including their sub-frame phase.
    pub fn continue_session_tempo_from(&mut self, previous: &mut Self) {
        let beat = previous.session_beat();
        let position = self.tempo_position(previous);
        self.seek_for_graph_install_with_phase(position);
        if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi)
            && midi.continue_session_tempo(old, position)
        {
            self.arrangement_running = previous.arrangement_running;
            let jump = self.session_beat() - beat;
            self.continue_session_wires_at_beat(previous, true, ReplacementVoices::Chase);
            self.time_jump(jump);
        }
    }

    /// Continue launches, slot phases and the scene clock on a graph whose tracks were added,
    /// deleted or moved, or whose slots were edited. The tempo and scene rows must be the same.
    /// Call it after `seek_for_graph_install`.
    ///
    /// Notes that changed are released and started again. The caller moves the other voices, or
    /// calls `chase_session_notes` for a track whose voices stay behind.
    pub fn continue_session_tracks_from(
        &mut self,
        previous: &mut Self,
        tracks: &crate::TrackMap,
    ) -> bool {
        if self.sample_rate != previous.sample_rate {
            return false;
        }
        let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) else {
            return false;
        };
        if !midi.continue_session_tracks(old, tracks) {
            return false;
        }
        self.set_sample_phase(previous.tempo.sample_phase());
        self.continue_playhead_from(previous);
        true
    }

    /// Start the sounding notes of a track again on this graph's instrument.
    pub fn chase_session_notes(&mut self, track: usize) {
        if let Some(midi) = &mut self.midi {
            midi.player.chase_track(track);
        }
    }

    /// Continue launches and slot phase after a same-generation mute, solo, or articulation map edit.
    pub fn continue_session_from(&mut self, previous: &mut Self) -> bool {
        self.continue_session_rows(previous, None)
    }

    pub fn continue_session_rows(&mut self, previous: &mut Self, inserted: Option<usize>) -> bool {
        self.rebind_session(previous, inserted, None)
    }

    /// Keep the running Session when an existing Session slot's length is the only edit.
    pub fn continue_resized_session_slot(
        &mut self,
        previous: &mut Self,
        slot: (usize, usize),
    ) -> bool {
        if let Some(tracks) = &self.session_audio
            && tracks.get(slot.0).is_some_and(|slots| {
                slots
                    .binary_search_by_key(&slot.1, |clip| clip.scene)
                    .is_ok()
            })
            && (self.sample_rate != previous.sample_rate
                || tracks.iter().enumerate().any(|(track, slots)| {
                    previous.active_slot(track).is_some_and(|scene| {
                        slots
                            .binary_search_by_key(&scene, |clip| clip.scene)
                            .ok()
                            .is_some_and(|index| slots[index].clip.has_disk_pages())
                    })
                }))
        {
            // A new streaming graph primes clip heads, not the active Session phase.
            return false;
        }
        self.rebind_session(previous, None, Some(slot))
    }

    fn rebind_session(
        &mut self,
        previous: &mut Self,
        inserted: Option<usize>,
        resized_slot: Option<(usize, usize)>,
    ) -> bool {
        let (Some(midi), Some(old_midi)) = (&mut self.midi, &mut previous.midi) else {
            return false;
        };
        if !midi.rebind_session(old_midi, inserted, resized_slot) {
            return false;
        }
        self.continue_playhead_from(previous);
        true
    }

    /// Place a freshly prepared graph at the playhead without resetting its devices.
    pub(crate) fn continue_position_from(&mut self, previous: &Self, frame: u64) {
        self.set_sample_phase(previous.tempo.sample_phase());
        self.position = frame;
        self.arrangement_running = previous.arrangement_running;
        self.locate_playhead(frame);
    }

    fn continue_playhead_from(&mut self, previous: &mut Self) {
        if self.sample_rate == previous.sample_rate {
            self.position = previous.position;
            self.loop_armed = previous.loop_armed;
            self.loop_fade.continue_from(&previous.loop_fade);
            std::mem::swap(&mut self.metronome, &mut previous.metronome);
        }
        self.arrangement_running = previous.arrangement_running;
    }

    /// Resolve an Arrangement beat against this graph's prepared clock.
    pub fn arrangement_frame_at(&self, beat: f64) -> u64 {
        self.tempo.beat_to_frame(beat, self.sample_rate)
    }

    /// The latest applied scene signature, if any. An authored meter lane leads DSP.
    pub fn session_meter(&self) -> Option<SessionMeter> {
        self.midi.as_ref()?.player.scene_meter()
    }

    /// Read the last applied scene clock change once, including automatic follows.
    pub fn take_scene_clock_change(&mut self) -> Option<SceneClockChange> {
        self.midi.as_mut()?.player.take_scene_clock_change()
    }

    pub fn has_session_clock(&self) -> bool {
        self.midi
            .as_ref()
            .is_some_and(|midi| midi.uses_player() || midi.player.scene_meter().is_some())
    }

    /// Reserve readback for the next span on the control thread. Rendering appends
    /// within the preallocated frame budget, even when it splits the span.
    pub fn observe_session_clock(&mut self, frames: usize) -> Result<(), crate::RenderError> {
        if let Some(midi) = &mut self.midi {
            midi.observe_clock(self.position, frames)?;
        }
        Ok(())
    }

    pub fn observed_session_clock(&self, frame: u64) -> Option<SessionClock> {
        self.midi
            .as_ref()?
            .observed_clock_at(frame, self.sample_rate, &self.tempo)
    }

    pub fn scene_bpm_override(&self) -> Option<f64> {
        self.midi.as_ref()?.player.scene_bpm_override()
    }

    /// Read the beat and BPM of each clock segment captured by the last observed render.
    pub fn observed_session_tempos(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.midi.iter().flat_map(|midi| midi.observed_tempos())
    }

    pub fn session_bpm(&self) -> f64 {
        if let Some(midi) = &self.midi
            && midi.uses_player()
        {
            return midi.player.bpm();
        }
        self.tempo.bpm_at(self.session_beat())
    }
}

pub(crate) fn scene_error(error: MidiError) -> SceneError {
    match error {
        MidiError::Scene(scene) => SceneError::InvalidScene(scene),
        MidiError::Track(track) | MidiError::SlotTrack(track) => SceneError::InvalidTrack(track),
        MidiError::RecordingBoundaryMissed => SceneError::RecordingBoundaryMissed,
        _ => SceneError::Unavailable,
    }
}
