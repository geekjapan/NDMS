// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use ndms_transport::TempoMap;
use serde_json::Value;

use super::GraphChange;

/// The project before an edit, to tell whether the running graph can stay and what a new
/// clock does to it. Every other edit hands its graph over through a `GraphMap`.
pub(crate) struct RoutingEdit {
    generation: u64,
    overrides: usize,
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
