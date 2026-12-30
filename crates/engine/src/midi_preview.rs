// SPDX-License-Identifier: AGPL-3.0-only
// Transport preview follows Nota's PianoRollView.ShowPreview, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{mem::swap, sync::Arc};

use ndms_clip::ClipEnvelopes;
use ndms_midi::{MidiEvent, MidiPlayer, MidiTimeline};
use ndms_mixer::{Automation, EffectId, MixTarget, Mixer, NodeId};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

use crate::{
    MIX_FRAMES, RenderError, Renderer, TrackSource, WarpClipId,
    instrument::ClipVolume,
    instrument_automation::{self, Address},
    prepare::{loop_window, prepare_midi_clip_volume},
};

/// A staged playback edit prepared without opening assets, instruments or plug-ins.
pub struct MidiPreview {
    edit: PreviewEdit,
    sample_rate: f64,
    tracks: usize,
}

enum PreviewEdit {
    Midi(Box<MidiSchedule>),
    Controllers(Box<MidiSchedule>),
    Slot(ndms_midi::SlotNotes),
    Clip {
        target: WarpClipId,
        curves: ClipEnvelopes,
        preview: bool,
    },
    MidiVolume {
        track: usize,
        volume: Vec<ClipVolume>,
        preview: bool,
    },
    Mixer {
        target: MixTarget,
        curve: Automation,
        automated: bool,
    },
    Device {
        target: DeviceTarget,
        curve: Automation,
    },
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    Hosted {
        insert: EffectId,
        parameter: u32,
        curve: crate::hosted::automation::TimedCurve,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceTarget {
    Insert(EffectId, Option<(usize, usize)>, usize),
    Instrument(usize, Address),
    Midi(usize, usize, Option<(usize, usize)>, usize),
}

pub(crate) struct MidiSchedule {
    pub(crate) timeline: Arc<MidiTimeline>,
    pub(crate) player: MidiPlayer,
    pub(crate) loop_releases: Option<Vec<MidiEvent>>,
    pub(crate) input_events: usize,
    pub(crate) preview: bool,
}

impl MidiPreview {
    /// Control-thread check shared by the desktop and C API. Track and device
    /// identities must also match before the caller publishes a note edit.
    pub fn only_notes_changed(before: &ProjectDocument, after: &ProjectDocument) -> bool {
        use serde_json::Value;

        fn equal_except(a: &Value, b: &Value, field: &str) -> bool {
            let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
                return false;
            };
            a.iter()
                .filter(|(key, _)| *key != field)
                .eq(b.iter().filter(|(key, _)| *key != field))
        }

        fn rows_match(
            a: &Value,
            b: &Value,
            field: &str,
            row: impl Fn(&Value, &Value) -> bool,
        ) -> bool {
            if !equal_except(a, b, field) {
                return false;
            }
            let (Some(a), Some(b)) = (a[field].as_array(), b[field].as_array()) else {
                return false;
            };
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a == b || row(a, b))
        }

        before.same_track_sidecars(after)
            && before.manifest() != after.manifest()
            && rows_match(before.manifest(), after.manifest(), "tracks", |a, b| {
                rows_match(a, b, "midiClips", |a, b| equal_except(a, b, "notes"))
            })
    }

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
        let input_events =
            crate::instrument::input_capacity(&timeline, loop_releases.as_deref(), 0)?;
        let player = if audio {
            timeline.new_player_with_audio()
        } else {
            timeline.new_player()
        };
        Ok(Self {
            edit: PreviewEdit::Midi(Box::new(MidiSchedule {
                timeline: Arc::new(timeline),
                player,
                loop_releases,
                input_events,
                preview: true,
            })),
            sample_rate,
            tracks: manifest["tracks"].as_array().map_or(0, Vec::len),
        })
    }

    pub fn prepare_slot_notes(
        document: &ProjectDocument,
        sample_rate: f64,
        track: usize,
        scene: usize,
    ) -> Result<Self, RenderError> {
        let tempo = TempoMap::from_manifest(document.manifest())?;
        let notes = ndms_midi::SlotNotes::prepare(document, &tempo, sample_rate, track, scene)?;
        Ok(Self {
            edit: PreviewEdit::Slot(notes),
            sample_rate,
            tracks: document.manifest()["tracks"].as_array().map_or(0, Vec::len),
        })
    }

    /// Stage edited controller lanes. Applying and undoing them sends the values that change at
    /// the playhead and leaves every note sounding.
    pub fn prepare_controller_automation(
        document: &ProjectDocument,
        sample_rate: f64,
        manual_tempo: Option<f64>,
    ) -> Result<Self, RenderError> {
        let tempo = preview_tempo(document, manual_tempo)?;
        let mut prepared = Self::prepare_at_tempo(document, sample_rate, &tempo)?;
        if let PreviewEdit::Midi(schedule) = prepared.edit {
            prepared.edit = PreviewEdit::Controllers(schedule);
        }
        Ok(prepared)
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

    /// Stage one edited lane. The parameter is the editor slot, including for named instruments,
    /// or the native number of a hosted plug-in parameter.
    pub fn prepare_device_automation(
        document: &ProjectDocument,
        sample_rate: f64,
        manual_tempo: Option<f64>,
        node: NodeId,
        index: usize,
        parameter: usize,
    ) -> Result<Self, RenderError> {
        let manifest = document.manifest();
        let owner = owner_row(manifest, node);
        let lane = &owner["automation"][index];
        let invalid = || RenderError::InvalidSetting("Invalid device automation preview".into());
        let slot = lane["deviceIndex"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok());
        let kind = lane["target"].as_i64();
        let tracks = manifest["tracks"].as_array().map_or(0, Vec::len);
        if lane["suppressRead"] == true || (kind != Some(3) && lane["paramIndex"] != parameter) {
            return Err(invalid());
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if kind == Some(3)
            && lane["chain"].is_null()
            && let Some(plugin) = hosted_plugin(owner, slot)
        {
            let number = lane["pluginParamId"]
                .as_str()
                .and_then(|id| plugin.automation_parameter_number(id))
                .filter(|&number| usize::try_from(number) == Ok(parameter))
                .ok_or_else(invalid)?;
            let tempo = match manual_tempo {
                Some(bpm) => TempoMap::constant(bpm)?,
                None => TempoMap::from_manifest(manifest)?,
            };
            let curve = lane_curve(lane).ok_or_else(invalid)?;
            return Ok(Self {
                edit: PreviewEdit::Hosted {
                    insert: EffectId { node, slot },
                    parameter: number,
                    curve: crate::hosted::automation::TimedCurve::new(curve, &tempo, sample_rate),
                },
                sample_rate,
                tracks,
            });
        }
        let target = match (node, kind, slot) {
            (_, Some(2), Some(slot)) => DeviceTarget::Insert(
                EffectId {
                    node,
                    slot: Some(slot),
                },
                ndms_mixer::rack_path(lane)?,
                parameter,
            ),
            (NodeId::Track(track), Some(2), None) => DeviceTarget::Instrument(
                track,
                Address::ChainEffect(
                    instrument_automation::instrument_effect(lane).ok_or_else(invalid)?,
                    u32::try_from(parameter).map_err(|_| invalid())?,
                ),
            ),
            (NodeId::Track(track), Some(3), None) if lane["chain"].is_null() => {
                let kind = owner["instrument"]["kind"].as_i64().unwrap_or(0);
                let id = lane["pluginParamId"].as_str().ok_or_else(invalid)?;
                if kind != 20 && instrument_automation::parameter_index(kind, id) != Some(parameter)
                {
                    return Err(invalid());
                }
                let address = if matches!(kind, 3 | 4) {
                    Address::Macro(parameter)
                } else {
                    Address::Instrument(parameter)
                };
                DeviceTarget::Instrument(track, address)
            }
            (NodeId::Track(track), Some(4), Some(slot)) if lane["chain"].is_null() => {
                DeviceTarget::Midi(track, slot, None, parameter)
            }
            (NodeId::Track(track), Some(4), None) => {
                let midi_slot = |value: &serde_json::Value| {
                    value
                        .as_i64()
                        .and_then(|address| (-1000_i64).checked_sub(address))
                        .and_then(|slot| usize::try_from(slot).ok())
                };
                let chain = lane["chain"]
                    .as_u64()
                    .and_then(|chain| usize::try_from(chain).ok())
                    .ok_or_else(invalid)?;
                let slot = midi_slot(&lane["slot"]).ok_or_else(invalid)?;
                if lane["deviceIndex"] == -1 {
                    DeviceTarget::Instrument(track, Address::ChainMidi(chain, slot, parameter))
                } else {
                    let host = midi_slot(&lane["deviceIndex"]).ok_or_else(invalid)?;
                    DeviceTarget::Midi(track, host, Some((chain, slot)), parameter)
                }
            }
            _ => return Err(invalid()),
        };
        let curve = lane_curve(lane).ok_or_else(invalid)?;
        Ok(Self {
            edit: PreviewEdit::Device { target, curve },
            sample_rate,
            tracks,
        })
    }

    pub fn prepare_clip_envelopes(
        document: &ProjectDocument,
        sample_rate: f64,
        track: usize,
        ordinal: usize,
    ) -> Result<Self, RenderError> {
        Self::prepare_clip_envelopes_at(
            document,
            sample_rate,
            WarpClipId::Arrangement {
                track,
                clip: ordinal,
            },
        )
    }

    pub fn prepare_clip_envelopes_at(
        document: &ProjectDocument,
        sample_rate: f64,
        target: WarpClipId,
    ) -> Result<Self, RenderError> {
        let tracks = &document.manifest()["tracks"];
        let invalid = || RenderError::InvalidSetting("Missing active preview clip".into());
        let (clip, target) = match target {
            WarpClipId::Arrangement { track, clip } => {
                let clips = tracks[track]["audioClips"].as_array().ok_or_else(invalid)?;
                let row = clips.get(clip).ok_or_else(invalid)?;
                // The renderer retains manifest order but omits inactive clips.
                let index = clips[..clip]
                    .iter()
                    .filter(|row| row["active"].as_bool() != Some(false))
                    .count();
                (row, WarpClipId::Arrangement { track, clip: index })
            }
            WarpClipId::Session { track, scene } => {
                let mut slots = tracks[track]["sessionSlots"]
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .filter(|slot| {
                        slot["scene"]
                            .as_u64()
                            .or_else(|| slot["scene"].is_null().then_some(0))
                            == Some(scene as u64)
                    });
                let row = &slots.next().ok_or_else(invalid)?["audio"];
                if !row.is_object() || slots.next().is_some() {
                    return Err(invalid());
                }
                (row, target)
            }
        };
        if clip["active"].as_bool() == Some(false) {
            return Err(invalid());
        }
        let curves = ClipEnvelopes::prepare(clip)
            .map_err(|error| RenderError::InvalidSetting(error.to_string()))?;
        Ok(Self {
            edit: PreviewEdit::Clip {
                target,
                curves,
                preview: true,
            },
            sample_rate,
            tracks: tracks.as_array().map_or(0, Vec::len),
        })
    }

    /// The volume envelopes of the MIDI clips on one track.
    pub fn prepare_midi_clip_volume(
        document: &ProjectDocument,
        sample_rate: f64,
        manual_tempo: Option<f64>,
        track: usize,
    ) -> Result<Self, RenderError> {
        let tempo = preview_tempo(document, manual_tempo)?;
        let tracks = &document.manifest()["tracks"];
        Ok(Self {
            edit: PreviewEdit::MidiVolume {
                track,
                volume: prepare_midi_clip_volume(&tracks[track], &tempo, sample_rate)?,
                preview: true,
            },
            sample_rate,
            tracks: tracks.as_array().map_or(0, Vec::len),
        })
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// A replacement may keep the rollback data only when it edits the same part of the graph.
    pub fn replaces(&self, previous: &Self) -> bool {
        match (&self.edit, &previous.edit) {
            (PreviewEdit::Slot(next), PreviewEdit::Slot(old)) => next.target() == old.target(),
            (PreviewEdit::Midi(_), PreviewEdit::Midi(_))
            | (PreviewEdit::Controllers(_), PreviewEdit::Controllers(_)) => true,
            (PreviewEdit::Clip { target, .. }, PreviewEdit::Clip { target: old, .. }) => {
                target == old
            }
            (PreviewEdit::MidiVolume { track, .. }, PreviewEdit::MidiVolume { track: old, .. }) => {
                track == old
            }
            (PreviewEdit::Mixer { target, .. }, PreviewEdit::Mixer { target: old, .. }) => {
                target == old
            }
            (PreviewEdit::Device { target, .. }, PreviewEdit::Device { target: old, .. }) => {
                target == old
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (
                PreviewEdit::Hosted {
                    insert, parameter, ..
                },
                PreviewEdit::Hosted {
                    insert: old_insert,
                    parameter: old_parameter,
                    ..
                },
            ) => (insert, parameter) == (old_insert, old_parameter),
            _ => false,
        }
    }
}

fn owner_row(manifest: &serde_json::Value, node: NodeId) -> &serde_json::Value {
    match node {
        NodeId::Track(track) => &manifest["tracks"][track],
        NodeId::Master => &manifest["master"],
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn hosted_plugin(owner: &serde_json::Value, slot: Option<usize>) -> Option<ndms_plugins::PluginId> {
    let (device, kind) = match slot {
        Some(slot) => (&owner["devices"][slot], "builtinKind"),
        None => (&owner["instrument"], "kind"),
    };
    (device[kind] == -1)
        .then(|| device["pluginId"].as_str()?.parse().ok())
        .flatten()
}

pub(crate) fn lane_curve(lane: &serde_json::Value) -> Option<Automation> {
    let points: Vec<ndms_mixer::Point> = serde_json::from_value(lane["points"].clone()).ok()?;
    if points.is_empty() {
        return None;
    }
    Automation::new(points).ok()
}

fn preview_tempo(document: &ProjectDocument, manual: Option<f64>) -> Result<TempoMap, RenderError> {
    Ok(match manual {
        Some(bpm) => TempoMap::constant(bpm)?,
        None => TempoMap::from_manifest(document.manifest())?,
    })
}

impl Renderer {
    /// Both graphs must differ only in arrangement notes. The caller has
    /// already positioned the replacement for a normal seek if voices changed.
    pub fn continue_midi_notes_from(&mut self, previous: &mut Self) -> bool {
        if self.position != previous.position || self.sample_rate != previous.sample_rate {
            return false;
        }
        self.continue_gate_audio(previous);
        let (Some(next), Some(old)) = (&mut self.midi, &mut previous.midi) else {
            return false;
        };
        let phase = previous.tempo.sample_phase();
        if !old.reconcile_arrangement(&mut next.timeline, &mut next.player, self.position, phase)
            || !self.continue_routing_from(previous)
        {
            return false;
        }
        self.set_sample_phase(phase);
        self.continue_session_wires(previous, true);
        self.take_routed_restart();
        true
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    fn hosted_processor(&mut self, id: EffectId) -> Option<&mut crate::hosted::HostedProcessor> {
        if id.slot.is_some() {
            return self.effects.hosted_mut(id);
        }
        let NodeId::Track(track) = id.node else {
            return None;
        };
        let TrackSource::Instrument(source) = self.tracks.get_mut(track)? else {
            return None;
        };
        match &mut source.instrument {
            crate::rack::TrackInstrument::Hosted(hosted) => Some(hosted),
            _ => None,
        }
    }

    /// Install a staged edit and return the previous data in the same storage.
    /// The preview must describe the same graph, with only its schedule, envelope or lane edited.
    pub fn swap_midi_preview(&mut self, prepared: &mut MidiPreview) -> bool {
        if prepared.sample_rate != self.sample_rate || prepared.tracks != self.tracks.len() {
            return false;
        }
        self.fence_ahead();
        match &mut prepared.edit {
            PreviewEdit::Slot(notes) => self.midi.as_mut().is_some_and(|midi| {
                Arc::get_mut(&mut midi.timeline)
                    .is_some_and(|timeline| midi.player.swap_slot_notes(timeline, notes))
            }),
            PreviewEdit::Midi(prepared) => {
                let Some(midi) = &mut self.midi else {
                    return false;
                };
                if !midi.can_swap_preview(prepared)
                    || !midi.swap_preview(prepared, self.position, self.tempo.sample_phase())
                {
                    return false;
                }

                swap(&mut self.midi_preview, &mut prepared.preview);
                true
            }
            PreviewEdit::Controllers(prepared) => {
                let Some(midi) = &mut self.midi else {
                    return false;
                };
                if !midi.can_swap_preview(prepared) {
                    return false;
                }
                let beat = self.tempo.frame_to_beat(self.position, self.sample_rate);
                if !midi.swap_controllers(&mut prepared.timeline, beat) {
                    return false;
                }
                swap(&mut self.midi_preview, &mut prepared.preview);
                true
            }
            PreviewEdit::Clip {
                target,
                curves,
                preview,
            } => {
                let clip = match *target {
                    WarpClipId::Arrangement { track, clip } => {
                        let Some(crate::TrackSource::Clips(clips)) = self.tracks.get_mut(track)
                        else {
                            return false;
                        };
                        clips.get_mut(clip)
                    }
                    WarpClipId::Session { track, scene } => self
                        .session_audio
                        .as_mut()
                        .and_then(|tracks| tracks.get_mut(track))
                        .and_then(|slots| {
                            let index =
                                slots.binary_search_by_key(&scene, |slot| slot.scene).ok()?;
                            Some(&mut slots[index].clip)
                        }),
                };
                if !clip.is_some_and(|clip| clip.swap_envelopes(curves)) {
                    return false;
                }
                if let WarpClipId::Arrangement { track, .. } = *target {
                    if let Some(hybrid) = &mut self.hybrid {
                        hybrid.swap_clip_preview(track, preview);
                    }
                    if let Some(ahead) = &mut self.ahead {
                        ahead.swap_clip_preview(track, preview);
                    }
                }
                true
            }
            PreviewEdit::MidiVolume {
                track,
                volume,
                preview,
            } => {
                let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(*track) else {
                    return false;
                };
                source.swap_clip_volume(volume);
                swap(&mut self.midi_preview, preview);
                true
            }
            PreviewEdit::Device { target, curve } => match *target {
                DeviceTarget::Insert(id, child, parameter) => self
                    .mixer
                    .swap_effect_automation(id, child, parameter, curve),
                DeviceTarget::Instrument(track, address) => {
                    let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(track) else {
                        return false;
                    };
                    source.automation.swap_curve(address, curve)
                }
                DeviceTarget::Midi(track, slot, child, parameter) => {
                    let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(track) else {
                        return false;
                    };
                    source
                        .chain
                        .automation
                        .get_mut(slot)
                        .is_some_and(|lanes| lanes.swap_curve(child, parameter, curve))
                }
            },
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            PreviewEdit::Hosted {
                insert,
                parameter,
                curve,
            } => self
                .hosted_processor(*insert)
                .is_some_and(|hosted| hosted.swap_curve(*parameter, curve)),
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
