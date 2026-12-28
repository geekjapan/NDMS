// SPDX-License-Identifier: AGPL-3.0-only
// Transport preview follows Nota's PianoRollView.ShowPreview, Copyright (c) 2026 Nota DAW Team and contributors.

use std::mem::swap;

use ndms_clip::ClipEnvelopes;
use ndms_midi::{MidiEvent, MidiPlayer, MidiTimeline};
use ndms_mixer::{Automation, MixTarget, Mixer};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

use crate::{MIX_FRAMES, RenderError, Renderer, prepare::loop_window};

/// A staged playback edit prepared without opening assets, instruments or plug-ins.
pub struct MidiPreview {
    edit: PreviewEdit,
    sample_rate: f64,
    tracks: usize,
}

enum PreviewEdit {
    Midi(Box<MidiSchedule>),
    Clip {
        track: usize,
        index: usize,
        curves: ClipEnvelopes,
    },
    Mixer {
        target: MixTarget,
        curve: Automation,
        automated: bool,
    },
}

pub(crate) struct MidiSchedule {
    pub(crate) timeline: MidiTimeline,
    pub(crate) player: MidiPlayer,
    pub(crate) loop_releases: Option<Vec<MidiEvent>>,
    pub(crate) input_events: usize,
    pub(crate) preview: bool,
}

impl MidiPreview {
    pub(crate) fn midi_schedule(&self) -> Option<&MidiSchedule> {
        match &self.edit {
            PreviewEdit::Midi(schedule) => Some(schedule),
            _ => None,
        }
    }

    pub fn prepare(document: &ProjectDocument, sample_rate: f64) -> Result<Self, RenderError> {
        let tempo = TempoMap::from_manifest(document.manifest())?;
        Self::prepare_at_tempo(document, sample_rate, &tempo)
    }

    pub fn prepare_at_tempo(
        document: &ProjectDocument,
        sample_rate: f64,
        tempo: &TempoMap,
    ) -> Result<Self, RenderError> {
        let manifest = document.manifest();
        let window = loop_window(&manifest["transport"], tempo, sample_rate)?;
        let timeline = MidiTimeline::prepare(document, tempo, sample_rate)?;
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
            edit: PreviewEdit::Midi(Box::new(MidiSchedule {
                timeline,
                player,
                loop_releases,
                input_events,
                preview: true,
            })),
            sample_rate,
            tracks: manifest["tracks"].as_array().map_or(0, Vec::len),
        })
    }

    pub fn prepare_track_automation(
        document: &ProjectDocument,
        sample_rate: f64,
        target: MixTarget,
    ) -> Result<Self, RenderError> {
        let manifest = document.manifest();
        Ok(Self {
            edit: PreviewEdit::Mixer {
                target,
                curve: Mixer::prepare_track_automation(manifest, target)?,
                automated: true,
            },
            sample_rate,
            tracks: manifest["tracks"].as_array().map_or(0, Vec::len),
        })
    }

    pub fn prepare_clip_envelopes(
        document: &ProjectDocument,
        sample_rate: f64,
        track: usize,
        ordinal: usize,
    ) -> Result<Self, RenderError> {
        let manifest = document.manifest();
        let clips = manifest["tracks"][track]["audioClips"]
            .as_array()
            .ok_or_else(|| RenderError::InvalidSetting("Missing preview track".into()))?;
        let clip = clips
            .get(ordinal)
            .filter(|clip| clip["active"].as_bool() != Some(false))
            .ok_or_else(|| RenderError::InvalidSetting("Missing active preview clip".into()))?;
        // The renderer retains manifest order but omits inactive clips.
        let index = clips[..ordinal]
            .iter()
            .filter(|clip| clip["active"].as_bool() != Some(false))
            .count();
        let curves = ClipEnvelopes::prepare(clip)
            .map_err(|error| RenderError::InvalidSetting(error.to_string()))?;
        Ok(Self {
            edit: PreviewEdit::Clip {
                track,
                index,
                curves,
            },
            sample_rate,
            tracks: manifest["tracks"].as_array().map_or(0, Vec::len),
        })
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// A replacement may keep the rollback data only when it edits the same part of the graph.
    pub fn replaces(&self, previous: &Self) -> bool {
        match (&self.edit, &previous.edit) {
            (PreviewEdit::Midi(_), PreviewEdit::Midi(_)) => true,
            (
                PreviewEdit::Clip { track, index, .. },
                PreviewEdit::Clip {
                    track: old_track,
                    index: old_index,
                    ..
                },
            ) => track == old_track && index == old_index,
            (PreviewEdit::Mixer { target, .. }, PreviewEdit::Mixer { target: old, .. }) => {
                target == old
            }
            _ => false,
        }
    }
}

impl Renderer {
    /// Install a staged edit and return the previous data in the same storage.
    /// The preview must describe the same graph, with only its MIDI schedule or mixer lane edited.
    pub fn swap_midi_preview(&mut self, prepared: &mut MidiPreview) -> bool {
        if prepared.sample_rate != self.sample_rate || prepared.tracks != self.tracks.len() {
            return false;
        }
        match &mut prepared.edit {
            PreviewEdit::Midi(prepared) => {
                let Some(midi) = &mut self.midi else {
                    return false;
                };
                if !midi.can_swap_preview(prepared)
                    || prepared.preview && midi.live.has_pressed_keys()
                {
                    return false;
                }

                midi.swap_preview(prepared, self.position, self.tempo.sample_phase());
                swap(&mut self.midi_preview, &mut prepared.preview);
                true
            }
            PreviewEdit::Clip {
                track,
                index,
                curves,
            } => {
                let Some(crate::TrackSource::Clips(clips)) = self.tracks.get_mut(*track) else {
                    return false;
                };
                clips
                    .get_mut(*index)
                    .is_some_and(|clip| clip.swap_envelopes(curves))
            }
            PreviewEdit::Mixer {
                target,
                curve,
                automated,
            } => self
                .mixer
                .swap_automation(*target, curve, automated)
                .is_ok(),
        }
    }
}
