// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use ndms_transport::TempoMap;
use serde_json::Value;

use super::GraphChange;

pub(crate) struct RoutingEdit {
    generation: u64,
    overrides: usize,
    instrument_overrides: usize,
    tempo_overridden: bool,
    tempo: Option<TempoMap>,
    document: Arc<ProjectDocument>,
    tracks: Vec<TrackId>,
    devices: Vec<DeviceId>,
    master: Vec<DeviceId>,
}

impl RoutingEdit {
    pub(crate) fn before(session: &ProjectSession) -> Self {
        let document = (session.document_identity().upgrade()).expect("current project document");
        let tracks = (0..rows(&document.manifest()["tracks"]).len())
            .map(|index| session.track_id(index).expect("project track identity"))
            .collect();
        Self {
            master: (0..rows(&document.manifest()["master"]["devices"]).len())
                .filter_map(|index| session.master_audio_device_id(index))
                .collect(),
            generation: session.stamp().generation,
            overrides: session.automation_override_count(),
            instrument_overrides: instrument_overrides(session),
            tempo_overridden: session.tempo_overridden(),
            tempo: session.playback_tempo().ok(),
            document,
            tracks,
            devices: session.device_order().collect(),
        }
    }

    fn same_tracks(&self, session: &ProjectSession) -> bool {
        self.generation == session.stamp().generation
            && session.device_order().eq(self.devices.iter().copied())
            && self.master.len() == rows(&session.document().manifest()["master"]["devices"]).len()
            && self
                .master
                .iter()
                .enumerate()
                .all(|(i, &id)| session.master_audio_device_id(i) == Some(id))
            && self.tracks.len() == rows(&session.document().manifest()["tracks"]).len()
            && self
                .tracks
                .iter()
                .enumerate()
                .all(|(index, &id)| session.track_id(index) == Some(id))
    }

    pub(crate) fn presentation_only(&self, session: &ProjectSession) -> bool {
        let before = self.document.manifest();
        let after = session.document().manifest();
        if !self.same_tracks(session) || self.overrides != session.automation_override_count() {
            return false;
        }
        if before == after {
            return !self.document.same_track_sidecars(session.document());
        }
        let fold = |old: &Value, next: &Value| same_except(old, next, &["folded", "preview"]);
        // The renderer hears live input only as events, so a changed source keeps its graph.
        let track = [
            &["instrument", "devices", "midiEffects"][..],
            &ndms_session::MidiInputRouting::FIELDS,
        ]
        .concat();
        same_except(before, after, &["tracks", "master"])
            && same_except(&before["master"], &after["master"], &["devices"])
            && same_rows(
                &before["master"]["devices"],
                &after["master"]["devices"],
                fold,
            )
            && same_rows(&before["tracks"], &after["tracks"], |old, next| {
                // An armed instrument takes live input. An armed audio track opens a monitor.
                let armed: &[_] = if old["type"] == 1 { &["armed"] } else { &[] };
                same_except(old, next, &[&track, armed].concat())
                    && fold(&old["instrument"], &next["instrument"])
                    && same_rows(&old["devices"], &next["devices"], fold)
                    && same_rows(&old["midiEffects"], &next["midiEffects"], midi_presentation)
            })
    }

    /// How the graph follows an edit that moved the project clock, if this one did.
    /// Launched slots continue only when the edit left everything they play from unchanged.
    pub(crate) fn tempo_change(&self, session: &ProjectSession) -> Option<GraphChange> {
        if self.generation != session.stamp().generation
            || self.tempo == session.playback_tempo().ok()
        {
            return None;
        }
        let before = self.document.manifest();
        let after = session.document().manifest();
        let other_overrides =
            |count: usize, tempo_overridden| count - usize::from(tempo_overridden);
        let kept = self.same_tracks(session)
            && other_overrides(self.overrides, self.tempo_overridden)
                == other_overrides(
                    session.automation_override_count(),
                    session.tempo_overridden(),
                )
            && same_except(before, after, &["tracks", "transport", "master"])
            && same_except(&before["master"], &after["master"], &["automation"])
            && same_rows(&before["tracks"], &after["tracks"], |old, next| {
                // Unwarped audio keeps its time, so its beats move with the tempo.
                same_except(old, next, &["audioClips", "takes", "frozenState"])
            });
        Some(if kept {
            GraphChange::ListenerTempo
        } else {
            GraphChange::Tempo
        })
    }

    pub(crate) fn midi_notes_only(&self, session: &ProjectSession) -> bool {
        self.same_tracks(session)
            && self.overrides == session.automation_override_count()
            && ndms_engine::MidiPreview::only_notes_changed(&self.document, session.document())
    }

    pub(crate) fn morphing_inserts_only(&self, session: &ProjectSession) -> bool {
        let before = self.document.manifest();
        let after = session.document().manifest();
        let strip = |old: &Value, next: &Value| {
            same_except(old, next, &["devices"])
                && same_rows(&old["devices"], &next["devices"], |a, b| {
                    a == b
                        || a["pluginId"].as_str().is_none_or(str::is_empty)
                            && match a["builtinKind"].as_u64() {
                                Some(20) => same_except(a, b, &["params", "state"]),
                                Some(29) => same_except(a, b, &["params"]),
                                _ => false,
                            }
                })
        };
        before != after
            && self.same_tracks(session)
            && same_except(before, after, &["tracks", "master"])
            && strip(&before["master"], &after["master"])
            && same_rows(&before["tracks"], &after["tracks"], strip)
    }

    pub(crate) fn matches(&self, session: &ProjectSession) -> bool {
        let before = self.document.manifest();
        let after = session.document().manifest();
        self.same_tracks(session)
            && before != after
            && same_except(
                before,
                after,
                &[
                    "tracks",
                    "transport",
                    "master",
                    "mixer",
                    "session",
                    "midiOutputRoles",
                ],
            )
            && same_session(&before["session"], &after["session"])
            && same_except(&before["transport"], &after["transport"], &["masterVolume"])
            && same_except(&before["mixer"], &after["mixer"], &["cueVolume", "panLaw"])
            && same_except(&before["master"], &after["master"], &["pan", "cvLinks"])
            && same_cv_links(&before["master"]["cvLinks"], &after["master"]["cvLinks"])
            && same_rows(&before["tracks"], &after["tracks"], |old, next| {
                // Replacing an External MIDI destination changes only its output wire.
                let instrument = &old["instrument"];
                if instrument != &next["instrument"]
                    && (instrument["kind"] != 19
                        || !same_except(instrument, &next["instrument"], &["externalMidi"]))
                {
                    return false;
                }
                same_except(
                    old,
                    next,
                    &[
                        "instrument",
                        "volume",
                        "pan",
                        "mute",
                        "solo",
                        "mainOutput",
                        "sends",
                        "sendPre",
                        "cue",
                        "devices",
                        "midiEffects",
                        "cvLinks",
                        "sessionSlots",
                    ],
                ) && same_rows(&old["sessionSlots"], &next["sessionSlots"], |old, next| {
                    same_except(
                        old,
                        next,
                        &[
                            "followA",
                            "followB",
                            "chanceA",
                            "chanceB",
                            "followBeats",
                            "jumpScene",
                            "followBypass",
                        ],
                    )
                }) && same_rows(&old["devices"], &next["devices"], |old, next| {
                    same_except(
                        old,
                        next,
                        &[
                            "sidechainSource",
                            "sidechainPart",
                            "sidechainTapPre",
                            "sidechainGain",
                            "sidechainMix",
                            "params",
                        ],
                    ) && compatible_params(old, next, DeviceKind::Audio)
                }) && same_rows(&old["midiEffects"], &next["midiEffects"], |old, next| {
                    same_except(old, next, &["params"])
                        && compatible_params(old, next, DeviceKind::Midi)
                }) && same_cv_links(&old["cvLinks"], &next["cvLinks"])
            })
    }

    pub(crate) fn instrument_controls(&self, session: &ProjectSession) -> bool {
        let before = self.document.manifest();
        let after = session.document().manifest();
        if !self.same_tracks(session) {
            return false;
        }
        if before == after {
            // Manual takeover and resume can change only runtime state.
            let current = session.automation_override_count();
            return current != self.overrides
                && self.instrument_overrides == self.overrides
                && instrument_overrides(session) == current
                && self.document.same_pattern_rows(session.document())
                && self.document.midi_map_rows() == session.document().midi_map_rows();
        }
        same_except(before, after, &["tracks"])
            && same_rows(&before["tracks"], &after["tracks"], |old, next| {
                if old == next {
                    return true;
                }
                if !same_except(old, next, &["instrument", "automation"])
                    || old["type"] != 1
                    || !other_lanes(old).eq(other_lanes(next))
                {
                    return false;
                }
                let (old, next) = (&old["instrument"], &next["instrument"]);
                let Some(kind) = crate::devices_editor::instrument_control_kind(old) else {
                    return false;
                };
                if crate::devices_editor::instrument_control_kind(next) != Some(kind) {
                    return false;
                }
                let same_source = if matches!(kind, 1 | 10) {
                    same_except(old, next, &["state", "sampler"])
                        && same_except(&old["sampler"], &next["sampler"], &["params"])
                } else {
                    // The first edit can materialize the implicit Synth as kind 0.
                    same_except(old, next, &["state", "kind"])
                };
                old["bypassed"] != true
                    && same_source
                    && ndms_instruments::compatible_control_edit(
                        kind,
                        (&*self.document, old),
                        (session.document(), next),
                    )
                    .unwrap_or(false)
            })
    }

    pub(crate) fn resized_session_slot(&self, session: &ProjectSession) -> Option<(usize, usize)> {
        let before = self.document.manifest();
        let after = session.document().manifest();
        if !self.same_tracks(session) || !same_except(before, after, &["tracks"]) {
            return None;
        }
        let mut resized = None;
        for (track, (old, next)) in rows(&before["tracks"])
            .iter()
            .zip(rows(&after["tracks"]))
            .enumerate()
        {
            if old == next {
                continue;
            }
            if !same_except(old, next, &["sessionSlots"]) {
                return None;
            }
            let track_kind = old["type"].as_u64();
            if !same_rows(&old["sessionSlots"], &next["sessionSlots"], |old, next| {
                if old == next {
                    return true;
                }
                let playable_kind = match track_kind {
                    Some(0) => old["audio"].is_object(),
                    Some(1) => old["audio"].is_null(),
                    _ => false,
                };
                let note_edit = track_kind == Some(1) && same_except(old, next, &["notes"]);
                if resized.is_some()
                    || !playable_kind
                    || !(note_edit || same_except(old, next, &["lengthBeats"]))
                {
                    return false;
                }
                let scene = if old["scene"].is_null() {
                    Some(0)
                } else {
                    old["scene"]
                        .as_u64()
                        .and_then(|scene| usize::try_from(scene).ok())
                };
                resized = scene.map(|scene| (track, scene));
                resized.is_some()
            }) {
                return None;
            }
        }
        resized
    }
}

fn same_session(before: &Value, after: &Value) -> bool {
    if !same_except(before, after, &["follow", "scenes"]) {
        return false;
    }
    let old = rows(&before["scenes"]);
    let new = rows(&after["scenes"]);
    let (short, long) = if old.len() <= new.len() {
        (old, new)
    } else {
        (new, old)
    };
    short
        .iter()
        .zip(long)
        .all(|(a, b)| same_except(a, b, &["follow", "followBeats"]))
        && long[short.len()..]
            .iter()
            .all(|row| same_except(row, &Value::Null, &["index", "follow", "followBeats"]))
}

fn midi_presentation(old: &Value, next: &Value) -> bool {
    if same_except(old, next, &["folded"]) {
        return true;
    }
    if !same_except(old, next, &["folded", "params"]) {
        return false;
    }
    let Some(kind) = crate::devices_editor::builtin_kind(DeviceKind::Midi, old)
        .and_then(|kind| usize::try_from(kind).ok())
        .and_then(|kind| ndms_midi_effects::MidiEffectKind::ALL.get(kind))
    else {
        return false;
    };
    if !old["pluginId"].is_null() {
        return false;
    }
    let (Ok(old_params), Ok(next_params)) = (
        ndms_midi_effects::parameter_values(old),
        ndms_midi_effects::parameter_values(next),
    ) else {
        return false;
    };
    let view = (0..kind.param_count()).rfind(|&i| kind.param(i).is_some_and(|p| p.name == "View"));
    old_params
        .iter()
        .zip(next_params)
        .enumerate()
        .all(|(i, (a, b))| *a == b || Some(i) == view)
}

fn other_lanes(owner: &Value) -> impl Iterator<Item = &Value> {
    rows(&owner["automation"])
        .iter()
        .filter(|lane| ndms_session::AutomationLaneKey::named_instrument(owner, lane).is_none())
}

fn instrument_overrides(session: &ProjectSession) -> usize {
    if !session.has_automation_overrides() {
        return 0;
    }
    rows(&session.document().manifest()["tracks"])
        .iter()
        .enumerate()
        .map(|(i, owner)| {
            if !crate::devices_editor::instrument_control_kind(&owner["instrument"])
                .is_some_and(ndms_instruments::supports_control_edits)
            {
                return 0;
            }
            session
                .overridden_automation(session.track_id(i))
                .filter(|&index| {
                    ndms_session::AutomationLaneKey::named_instrument(
                        owner,
                        &owner["automation"][index],
                    )
                    .is_some()
                })
                .count()
        })
        .sum()
}

fn compatible_params(old: &Value, next: &Value, stage: DeviceKind) -> bool {
    old["params"] == next["params"]
        || old["pluginId"].is_null()
            && crate::devices_editor::builtin_kind(stage, old)
                .is_some_and(|kind| stage.supports_builtin_effect(kind))
}

fn same_cv_links(before: &Value, after: &Value) -> bool {
    same_rows(before, after, |old, next| {
        same_except(old, next, &["depth"])
    })
}

fn same_except(before: &Value, after: &Value, ignored: &[&str]) -> bool {
    if before == after {
        return true;
    }
    if !(before.is_object() || before.is_null()) || !(after.is_object() || after.is_null()) {
        return false;
    }
    [(before, after), (after, before)]
        .into_iter()
        .all(|(left, right)| {
            left.as_object().into_iter().flatten().all(|(key, value)| {
                ignored.contains(&key.as_str()) || right.get(key) == Some(value)
            })
        })
}

fn same_rows(before: &Value, after: &Value, mut equal: impl FnMut(&Value, &Value) -> bool) -> bool {
    before == after
        || (before.is_array()
            && after.is_array()
            && rows(before).len() == rows(after).len()
            && rows(before)
                .iter()
                .zip(rows(after))
                .all(|(old, next)| equal(old, next)))
}

fn rows(value: &Value) -> &[Value] {
    crate::song::array(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_session::{Command, DeviceKind};

    #[test]
    fn implicit_synth_controls_survive_the_first_edit_and_undo() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "tracks":[{"type":1}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let before = RoutingEdit::before(&session);
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 5,
                    value: 0.18,
                }],
            )
            .unwrap();
        assert!(before.instrument_controls(&session));
        let edited = RoutingEdit::before(&session);
        session.undo(session.stamp()).unwrap();
        assert!(edited.instrument_controls(&session));
    }

    #[test]
    fn midi_card_size_keeps_rendering_until_a_musical_parameter_changes() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type":1, "midiEffects":[{"kind":5}]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
        let before = RoutingEdit::before(&session);
        for index in [11, 12] {
            session
                .apply(
                    session.stamp(),
                    &[Command::SetDeviceParameter {
                        device,
                        index,
                        value: 1.0,
                    }],
                )
                .unwrap();
            assert_eq!(before.presentation_only(&session), index == 11);
        }
    }

    #[test]
    fn sampler_control_edits_require_an_unchanged_source_and_program() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..8192)
                .map(|i| [(i % 53 - 26) as f32 / 128.; 2])
                .collect(),
        };
        for file in ["tone.wav", "other.wav"] {
            audio.write_pcm16(&root.join(file)).unwrap();
        }
        let manifest = serde_json::json!({"formatVersion":39,"tracks":[{
            "type":1,"instrument":{"kind":1,"sampler":{"sample":"tone.wav"}},
            "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[
                {"pitch":60,"start":0,"length":0.25,"velocity":1.0}
            ]}]
        }]});
        std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(root).unwrap());
        let device = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let mut playing = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        let mut pcm = [[0.; 2]; 2048];
        playing.process(&mut pcm);
        assert!(pcm.iter().any(|x| x[0].abs() > 0.01));
        for (index, value, audible) in [(15, 0.2, true), (4, 0.2, true), (4, 0.75, false)] {
            let before = RoutingEdit::before(&session);
            session
                .apply(
                    session.stamp(),
                    &[Command::SetDeviceParameter {
                        device,
                        index,
                        value,
                    }],
                )
                .unwrap();
            assert!(before.instrument_controls(&session));
            let mut next = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
            assert!(next.continue_routing_from(&mut playing));
            next.continue_session_wires(&mut playing, true);
            next.process(&mut pcm[..256]);
            if audible {
                assert!(pcm[..256].iter().any(|x| x[0].abs() > 0.01));
            } else {
                assert!(pcm[1..256].iter().all(|frame| *frame == [0.; 2]));
            }
            playing = next;
        }
        let mut program = ndms_instruments::SamplerProgram::default();
        program.set_cuts(vec![1024]);
        for change in [
            Command::SetSamplerSample {
                device,
                sample: "other.wav".into(),
            },
            Command::SetSamplerProgram { device, program },
        ] {
            let before = RoutingEdit::before(&session);
            session.apply(session.stamp(), &[change]).unwrap();
            assert!(!before.instrument_controls(&session));
            let changed = RoutingEdit::before(&session);
            session.undo(session.stamp()).unwrap();
            assert!(!changed.instrument_controls(&session));
        }
    }

    #[test]
    fn chamber_and_fusion_only_keep_the_original_device_order() {
        for kind in [20, 29] {
            let document = ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion": 39,
                    "tracks": [{"type":0, "devices":[{"builtinKind":kind},{"builtinKind":kind}]}]
                }))
                .unwrap();
            let mut session = ProjectSession::new(document);
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            let before = RoutingEdit::before(&session);
            session
                .apply(
                    session.stamp(),
                    &[Command::SetDeviceParameter {
                        device,
                        index: if kind == 20 { 6 } else { 4 },
                        value: 0.5,
                    }],
                )
                .unwrap();
            assert!(before.morphing_inserts_only(&session));
            session
                .apply(session.stamp(), &[Command::MoveDevice { device, index: 1 }])
                .unwrap();
            assert!(!before.morphing_inserts_only(&session));
            assert!(!before.matches(&session));
        }
    }

    #[test]
    fn equally_typed_processors_cannot_exchange_playing_state() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type":1, "midiEffects":[{"kind":4},{"kind":4}]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
        let before = RoutingEdit::before(&session);
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetDeviceParameter {
                        device,
                        index: 0,
                        value: 1.5,
                    },
                    Command::MoveDevice { device, index: 1 },
                ],
            )
            .unwrap();
        assert_eq!(session.device_id(track, DeviceKind::Midi, 1), Some(device));
        assert!(!before.matches(&session));
        assert!(!before.presentation_only(&session));
        session.undo(session.stamp()).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 1.5,
                }],
            )
            .unwrap();
        assert!(before.matches(&session));
        assert!(!before.presentation_only(&session));
    }

    #[test]
    fn a_tempo_edit_continues_slots_only_when_nothing_else_they_play_from_changed() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[
                    {"type":0,"audioClips":[{"sample":"a.wav","startBeat":4,"lengthFrames":8}]},
                    {"type":1,"instrument":{"kind":0},"sessionSlots":[
                        {"scene":0,"lengthBeats":4,"notes":[]}
                    ]}
                ]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(1).unwrap();
        let tempo = |bpm| Command::SetTempo { bpm };
        let volume = Command::SetVolume { track, value: 0.5 };
        let mute = Command::SetMute { track, value: true };
        let mut apply = |commands: &[Command]| {
            let before = RoutingEdit::before(&session);
            session.apply_manual(session.stamp(), commands).unwrap();
            before.tempo_change(&session)
        };
        // The unwarped clip moves to beat 5 with the tempo.
        assert!(matches!(
            apply(&[tempo(150.)]),
            Some(GraphChange::ListenerTempo)
        ));
        assert!(apply(std::slice::from_ref(&volume)).is_none());
        assert!(matches!(
            apply(&[tempo(90.), mute]),
            Some(GraphChange::Tempo)
        ));
        assert_eq!(
            session.document().manifest()["tracks"][0]["audioClips"][0]["startBeat"],
            3.0
        );
    }

    #[test]
    fn live_routing_undo_keeps_the_slot_only_for_compatible_graphs() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "sceneCount": 1,
                "tracks": [
                    {"type": 1, "instrument": {"kind": 0},
                     "sessionSlots": [{"scene": 0, "lengthBeats": 1.0}],
                     "devices": [{"builtinKind": 16}]},
                    {"type": 0},
                    {"type": 2, "returnIndex": 0}
                ]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let before = RoutingEdit::before(&session);
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetSend {
                        track,
                        bus: 0,
                        value: 0.75,
                    },
                    Command::SetSendPre {
                        track,
                        bus: 0,
                        value: true,
                    },
                    Command::SetMute { track, value: true },
                ],
            )
            .unwrap();
        assert!(before.matches(&session));
        let routed = RoutingEdit::before(&session);
        session.undo(session.stamp()).unwrap();
        assert!(routed.matches(&session));
        session.redo(session.stamp()).unwrap();
        assert!(before.matches(&session));

        let routed = RoutingEdit::before(&session);
        session
            .apply(session.stamp(), &[Command::MoveTrack { track, index: 1 }])
            .unwrap();
        assert!(!routed.matches(&session));
        let moved = RoutingEdit::before(&session);
        session.undo(session.stamp()).unwrap();
        assert!(!moved.matches(&session));
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceBypass {
                    device,
                    bypassed: true,
                }],
            )
            .unwrap();
        assert!(!routed.matches(&session));
        session.undo(session.stamp()).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetSessionSlotLength {
                    track,
                    scene: 0,
                    length_beats: 2.0,
                }],
            )
            .unwrap();
        assert!(!routed.matches(&session));
        assert_eq!(routed.resized_session_slot(&session), Some((0, 0)));
        let resized = RoutingEdit::before(&session);
        session.undo(session.stamp()).unwrap();
        assert_eq!(resized.resized_session_slot(&session), Some((0, 0)));
        session
            .apply(session.stamp(), &[Command::DeleteTrack { track }])
            .unwrap();
        assert!(!routed.matches(&session));
    }

    #[test]
    fn an_audio_slot_length_edit_keeps_its_target_only_when_other_content_matches() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "sessionSlots": [{
                    "scene": 2, "lengthBeats": 1.5, "loop": true,
                    "audio": {"sample": "synthetic.wav", "lengthFrames": 24_000, "warpEnabled": 1}
                }]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let before = RoutingEdit::before(&session);
        let length = Command::SetSessionSlotLength {
            track,
            scene: 2,
            length_beats: 2.,
        };
        session
            .apply(session.stamp(), std::slice::from_ref(&length))
            .unwrap();
        assert_eq!(before.resized_session_slot(&session), Some((0, 2)));
        session.undo(session.stamp()).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    length,
                    Command::SetSessionSlot {
                        track,
                        scene: 2,
                        settings: ndms_session::SessionSlotPatch {
                            loop_enabled: Some(false),
                            ..Default::default()
                        },
                    },
                ],
            )
            .unwrap();
        assert_eq!(before.resized_session_slot(&session), None);
    }

    #[test]
    fn live_follow_edits_preserve_session_playback_without_accepting_new_slot_content() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "sceneCount":2,
                "tracks":[{"type":1, "sessionSlots":[{"scene":0, "lengthBeats":4}]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        for command in [
            Command::SetSessionFollowEnabled { enabled: false },
            Command::SetSessionScene {
                scene: 0,
                settings: ndms_session::SessionScenePatch {
                    follow_next_after_beats: Some(8.),
                    ..Default::default()
                },
            },
            Command::SetSessionSlot {
                track,
                scene: 0,
                settings: ndms_session::SessionSlotPatch {
                    follow_a: Some(4),
                    follow_b: Some(9),
                    jump_scene: Some(1),
                    chance_a: Some(75),
                    chance_b: Some(25),
                    follow_beats: Some(2.),
                    follow_bypass: Some(true),
                    ..Default::default()
                },
            },
        ] {
            let before = RoutingEdit::before(&session);
            session.apply_manual(session.stamp(), &[command]).unwrap();
            assert!(before.matches(&session));
            let after = RoutingEdit::before(&session);
            session.undo(session.stamp()).unwrap();
            assert!(after.matches(&session));
            session.redo(session.stamp()).unwrap();
            assert!(before.matches(&session));
        }
        let before = RoutingEdit::before(&session);
        session
            .apply_manual(
                session.stamp(),
                &[Command::ClearSessionSlot { track, scene: 0 }],
            )
            .unwrap();
        assert!(!before.matches(&session));
    }
}

#[test]
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn controller_assignment_undo_redo_keep_the_live_renderer() {
    use crate::{Action, Desktop};
    use ndms_session::{Command, ControllerOverride, ControllerTarget};
    use std::time::{Duration, Instant};
    let ctx = eframe::egui::Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "tracks": [{"type": 0, "name": "Input"}]
            }))
            .unwrap(),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let tempo = session.playback_tempo().unwrap();
    app.playback
        .prepare_test_output(&ctx, session, Some(0.0))
        .unwrap();
    let tick = |app: &mut Desktop| {
        let session = &mut app.workspace.as_mut().unwrap().session;
        app.playback.tick(
            &ctx,
            session,
            &tempo,
            128.0,
            super::RecordingActivity::default(),
            |_| {},
        );
        assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    while !app
        .playback
        .snapshot
        .is_some_and(|snap| snap.playing && snap.position > 0)
    {
        assert!(Instant::now() < deadline);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(1));
    }
    let change = Command::SetControllerOverride {
        target: ControllerTarget::Gain(track),
        change: ControllerOverride::Unbind,
    };
    for (action, expected) in [
        (Action::ControllerCommands(vec![change]), 1),
        (Action::Undo, 0),
        (Action::Redo, 1),
    ] {
        app.dispatch(action, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.controller_overrides().len(), expected);
        assert!(app.playback.pending.is_none());
        assert_eq!(app.playback.graph_target, Some(super::stamp(session)));
        tick(&mut app);
        assert!(app.playback.playing);
    }
}
