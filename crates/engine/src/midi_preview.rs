// SPDX-License-Identifier: AGPL-3.0-only
// Transport preview follows Nota's PianoRollView.ShowPreview, Copyright (c) 2026 Nota DAW Team and contributors.

use std::mem::swap;

use ndms_midi::{MidiEvent, MidiPlayer, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

use crate::{MIX_FRAMES, RenderError, Renderer, prepare::loop_window};

/// A note-only Arrangement edit prepared without opening assets, instruments or plug-ins.
pub struct MidiPreview {
    pub(crate) timeline: MidiTimeline,
    pub(crate) player: MidiPlayer,
    pub(crate) loop_releases: Option<Vec<MidiEvent>>,
    pub(crate) input_events: usize,
    pub(crate) preview: bool,
    sample_rate: f64,
    tracks: usize,
}

impl MidiPreview {
    pub fn prepare(document: &ProjectDocument, sample_rate: f64) -> Result<Self, RenderError> {
        let manifest = document.manifest();
        let tempo = TempoMap::from_manifest(manifest)?;
        let window = loop_window(&manifest["transport"], &tempo, sample_rate)?;
        let timeline = MidiTimeline::prepare(document, &tempo, sample_rate)?;
        let audio = window.is_none() && timeline.audio_slots().next().is_some();
        let loop_releases = window.map(|window| {
            timeline.arrangement_loop_releases_at_sample(
                window.end_frame(window.start_phase) as f64 + window.start_phase,
            )
        });
        if !timeline.fits_arrangement_chase(
            MIX_FRAMES as u32 + 2,
            loop_releases.as_ref().map_or(0, Vec::len),
        ) {
            return Err(RenderError::MidiCapacity);
        }
        let input_events = crate::instrument::input_capacity(&timeline, loop_releases.as_deref())?;
        let player = if audio {
            timeline.new_player_with_audio()
        } else {
            timeline.new_player()
        };
        Ok(Self {
            timeline,
            player,
            loop_releases,
            input_events,
            preview: true,
            sample_rate,
            tracks: manifest["tracks"].as_array().map_or(0, Vec::len),
        })
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }
}

impl Renderer {
    /// Install a prepared schedule and return the previous schedule in the same storage.
    /// Both timelines must describe the same graph and differ only in Arrangement notes.
    pub fn swap_midi_preview(&mut self, prepared: &mut MidiPreview) -> bool {
        if prepared.sample_rate != self.sample_rate || prepared.tracks != self.tracks.len() {
            return false;
        }
        let Some(midi) = &mut self.midi else {
            return false;
        };
        if !midi.can_swap_preview(prepared) || prepared.preview && midi.live.has_pressed_keys() {
            return false;
        }

        midi.swap_preview(prepared, self.position, self.tempo.sample_phase());
        swap(&mut self.midi_preview, &mut prepared.preview);
        true
    }
}
