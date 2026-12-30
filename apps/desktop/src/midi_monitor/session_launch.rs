// SPDX-License-Identifier: AGPL-3.0-only
// Session launch Learn follows Nota MidiLearnService.cs and SessionLaunch.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Context, Response, Ui};
use ndms_session::{Command, LaunchMapping, LaunchTarget, ProjectSession, Stamp};

use crate::playback::MappedSource;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Learn {
    pub stamp: Stamp,
    pub target: LaunchTarget,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Edge {
    pub stamp: Stamp,
    pub target: LaunchTarget,
    source: MappedSource,
    kind: EdgeKind,
}

impl Edge {
    /// A pinned button only presses, at full velocity (ControllerService.cs 951-956).
    pub(super) fn pinned(stamp: Stamp, target: LaunchTarget) -> Self {
        Self {
            stamp,
            target,
            source: MappedSource::Midi,
            kind: EdgeKind::Press(u16::MAX),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EdgeKind {
    Press(u16),
    Release { last_holder: bool },
}

pub(crate) fn prepare(ctx: &Context, armed: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("session-launch-learn-armed"), armed));
}

pub(crate) fn armed(ui: &Ui) -> bool {
    ui.data(|data| {
        data.get_temp(egui::Id::new("session-launch-learn-armed"))
            .unwrap_or(false)
    })
}

pub(crate) fn pick(ui: &Ui, response: &Response, stamp: Stamp, target: LaunchTarget) {
    if response.clicked() {
        ui.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("session-launch-learn-pick"),
                Learn { stamp, target },
            )
        });
    }
}

pub(crate) fn take_pick(ctx: &Context) -> Option<Learn> {
    ctx.data_mut(|data| {
        let id = egui::Id::new("session-launch-learn-pick");
        let picked = data.get_temp(id);
        data.remove::<Learn>(id);
        picked
    })
}

pub(super) fn learn_command(
    learn: Learn,
    mapping: LaunchMapping,
    session: &ProjectSession,
) -> Result<Command, &'static str> {
    if learn.stamp != session.stamp() {
        return Err("The Session grid changed. Select a launch button again.");
    }
    Ok(Command::SetSessionLaunchMapping {
        target: learn.target,
        mapping: Some(mapping),
    })
}

pub(super) fn label(session: &ProjectSession, target: LaunchTarget) -> String {
    let scene = match target {
        LaunchTarget::Scene(scene) | LaunchTarget::Slot { scene, .. } => scene,
    };
    let scene_name = crate::song::array(&session.document().manifest()["session"]["scenes"])
        .iter()
        .find(|node| node["index"].as_u64() == Some(scene as u64))
        .and_then(|node| node["name"].as_str())
        .filter(|name| !name.trim().is_empty())
        .map_or_else(|| format!("Scene {}", scene + 1), str::to_owned);
    match target {
        LaunchTarget::Scene(_) => crate::settings::loc_format("Launch · {0}", &[&scene_name]),
        LaunchTarget::Slot { track, .. } => {
            let track = super::mapping::track_name(session, track).unwrap_or("Unnamed track");
            crate::settings::loc_format("Launch · {0} · {1}", &[track, &scene_name])
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Routing<'a> {
    pub mappings: &'a [(LaunchTarget, LaunchMapping)],
    pub stamp: Stamp,
    pub editing: bool,
    pub recording: &'a [LaunchTarget],
}

pub(super) struct Holds<K> {
    held: Vec<Held<K>>,
}

struct Held<K> {
    key: K,
    source: MappedSource,
    target: LaunchTarget,
    invert: bool,
}

impl<K> Default for Holds<K> {
    fn default() -> Self {
        Self { held: Vec::new() }
    }
}

impl<K: Copy + Eq> Holds<K> {
    pub fn clear(&mut self) {
        self.held.clear();
    }

    pub fn release(
        &mut self,
        routing: Routing<'_>,
        mut release: impl FnMut(K, bool) -> bool,
        output: &mut Vec<Edge>,
    ) {
        let mut released = Vec::new();
        self.held.retain(|hold| {
            if release(hold.key, hold.invert) {
                released.push((hold.source, hold.target));
                false
            } else {
                true
            }
        });
        for (index, &(source, target)) in released.iter().enumerate() {
            let last_holder = !self.held.iter().any(|hold| hold.target == target)
                && !released[index + 1..]
                    .iter()
                    .any(|&(_, later)| later == target);
            if last_holder || matches!(source, MappedSource::Gamepad(_)) {
                let edge = Edge {
                    stamp: routing.stamp,
                    target,
                    source,
                    kind: EdgeKind::Release { last_holder },
                };
                if !output.contains(&edge) {
                    output.push(edge);
                }
            }
        }
    }

    pub fn edge(
        &mut self,
        routing: Routing<'_>,
        input: (K, MappedSource, ndms_session::LaunchSource),
        (before, pressed): (bool, bool),
        velocity: u16,
        captured: bool,
        output: &mut Vec<Edge>,
    ) -> bool {
        let (key, source, mapped_control) = input;
        let mut matched = false;
        if before != pressed {
            self.release(
                routing,
                |owner, invert| owner == key && pressed == invert,
                output,
            );
        }
        for &(target, mapping) in routing.mappings {
            if mapping.source != mapped_control {
                continue;
            }
            matched = true;
            if captured
                || before == pressed
                || pressed == mapping.invert
                || (!routing.editing && !routing.recording.contains(&target))
            {
                continue;
            }
            if !self.held.iter().any(|hold| hold.target == target) {
                output.push(Edge {
                    stamp: routing.stamp,
                    target,
                    source,
                    kind: EdgeKind::Press(if mapping.invert { u16::MAX } else { velocity }),
                });
            }
            if matches!(target, LaunchTarget::Slot { .. })
                && !self
                    .held
                    .iter()
                    .any(|hold| hold.key == key && hold.target == target)
            {
                self.held.push(Held {
                    key,
                    source,
                    target,
                    invert: mapping.invert,
                });
            }
        }
        matched
    }
}

impl super::Monitor {
    fn mapped_source_active(&self, source: crate::playback::MappedSource) -> bool {
        match source {
            MappedSource::Screen => true,
            MappedSource::Midi => {
                self.controller.input_connected() && !self.controller.listening_paused
            }
            MappedSource::Gamepad(id) => self.controller.gamepad_launch_active(id),
        }
    }
}

impl crate::Desktop {
    pub(crate) fn controller_launch_available(&self) -> bool {
        // MainWindow.Gamepad.cs:77 and MainWindow.Scripts.cs:286: Settings is its own window, so
        // controller mappings and MIDI tool launches remain available while Settings is open.
        self.workspace.is_some()
            && !self.strata_busy()
            && !self.exit_approved
            && !self.show_welcome
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && self.after_export.is_none()
    }

    /// MIDI user tools and script listeners still run while Settings is open (F2327-4),
    /// leaving `controller_launch_available` unchanged for controller/gamepad handling.
    pub(crate) fn midi_tool_available(&self) -> bool {
        self.workspace.is_some()
            && !self.strata_busy()
            && !self.exit_approved
            && !self.show_welcome
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && self.after_export.is_none()
            && !self.recording.busy()
    }

    pub(crate) fn controller_recording_slots(&self) -> Vec<LaunchTarget> {
        if !self.controller_launch_available() {
            return Vec::new();
        }
        self.recording
            .slot_indicators()
            .map(|(track, scene, _)| LaunchTarget::Slot { track, scene })
            .collect()
    }

    pub(crate) fn sync_mapped_session_sources(&mut self) {
        let allowed = self.controller_launch_available()
            && !self.recording.busy()
            && self.freeze.is_none()
            && self.export.is_none();
        let gamepad_allowed = self.settings.current.gamepad_input_enabled();
        let monitor = &self.midi_monitor;
        self.playback.retain_mapped_session_sources(|source| {
            allowed
                && (!matches!(source, MappedSource::Gamepad(_)) || gamepad_allowed)
                && monitor.mapped_source_active(source)
        });
    }

    pub(super) fn toggle_profile_session_selection(&mut self, ctx: &Context) {
        use crate::studio::SessionSelection;
        let Some(workspace) = &self.workspace else {
            return;
        };
        let session = &workspace.session;
        let target = match self.studio.session_selection(session) {
            Some(SessionSelection::Scene(scene)) => LaunchTarget::Scene(scene),
            Some(SessionSelection::Slot { track, scene }) => LaunchTarget::Slot { track, scene },
            None => return,
        };
        self.controller_launch_with_toggle(
            ctx,
            Edge {
                stamp: session.stamp(),
                target,
                source: MappedSource::Midi,
                kind: EdgeKind::Press(u16::MAX),
            },
            true,
        );
    }

    pub(crate) fn controller_launch(&mut self, ctx: &Context, edge: Edge) {
        self.controller_launch_with_toggle(ctx, edge, false);
    }

    fn controller_launch_with_toggle(&mut self, ctx: &Context, edge: Edge, toggle: bool) {
        let Some(workspace) = self.workspace.as_ref() else {
            return;
        };
        let session = &workspace.session;
        if session.stamp() != edge.stamp
            || matches!(edge.kind, EdgeKind::Press(_)) && !self.controller_launch_available()
        {
            return;
        }
        let active_take = self
            .recording
            .slot_indicators()
            .map(|(track, scene, _)| LaunchTarget::Slot { track, scene })
            .find(|target| *target == edge.target);
        use crate::{Action, studio::StudioPlayback::*};
        match launch_action(session, edge, self.recording.busy(), active_take) {
            Some(Action::Studio(ReleaseSlot { track, scene }))
                if matches!(edge.kind, EdgeKind::Release { last_holder: false }) =>
            {
                self.playback
                    .withdraw_mapped_slot(edge.source, track, scene);
            }
            Some(Action::Studio(
                action @ (LaunchScene(_) | LaunchSlotWithVelocity { .. } | ReleaseSlot { .. }),
            )) => {
                let group = matches!(action, LaunchSlotWithVelocity { track, .. }
                    if session.track_index(track)
                        .is_some_and(|index| session.document().manifest()["tracks"][index]["type"] == 3));
                let action = match action {
                    LaunchSlotWithVelocity { track, scene, .. } if toggle && !group => {
                        ToggleSlot { track, scene }
                    }
                    _ => action,
                };
                let allow_preparation = !group
                    && !self.playback.has_graph()
                    && self.export.is_none()
                    && self.freeze.is_none()
                    && (self.play_ready() || workspace.assets.validation.is_none());
                if let Err(error) = self.playback.mapped_session_action(
                    ctx,
                    session,
                    edge.source,
                    action,
                    allow_preparation,
                ) {
                    self.error("Session playback request failed", error);
                }
            }
            Some(action) => self.dispatch(action, ctx),
            None => {}
        }
    }
}

fn launch_action(
    session: &ProjectSession,
    edge: Edge,
    recording: bool,
    active_take: Option<LaunchTarget>,
) -> Option<crate::Action> {
    use crate::{Action, record::RecordingAction, studio::StudioPlayback};
    let scene = match edge.target {
        LaunchTarget::Scene(scene) | LaunchTarget::Slot { scene, .. } => scene,
    };
    if scene >= crate::studio::scene_count(session) {
        return None;
    }
    match edge.target {
        LaunchTarget::Scene(scene) => (!recording && matches!(edge.kind, EdgeKind::Press(_)))
            .then_some(Action::Studio(StudioPlayback::LaunchScene(scene))),
        LaunchTarget::Slot { track, scene } => {
            let node = super::mapping::tracks(session).get(session.track_index(track)?)?;
            let kind = node["type"].as_u64().unwrap_or_default();
            if !matches!(kind, 0 | 1 | 3) {
                return None;
            }
            let clip = crate::song::array(&node["sessionSlots"])
                .iter()
                .find(|clip| clip["scene"].as_u64().unwrap_or(0) == scene as u64);
            let EdgeKind::Press(velocity) = edge.kind else {
                let held =
                    clip.is_some_and(|clip| matches!(clip["launchMode"].as_u64(), Some(1 | 3)));
                return held
                    .then_some(Action::Studio(StudioPlayback::ReleaseSlot { track, scene }));
            };
            if active_take == Some(edge.target) {
                return Some(Action::Recording(RecordingAction::StopSlot(track)));
            }
            if recording {
                return None;
            }
            if clip.is_some() || kind == 3 {
                Some(Action::Studio(StudioPlayback::LaunchSlotWithVelocity {
                    track,
                    scene,
                    velocity,
                }))
            } else if node["armed"] == true {
                Some(Action::Recording(RecordingAction::RecordSlot {
                    track,
                    scene,
                }))
            } else if !crate::song::array(&node["sessionNoStop"])
                .iter()
                .any(|row| row.as_u64() == Some(scene as u64))
            {
                Some(Action::Studio(StudioPlayback::StopSlot(track)))
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ndms_io::gamepad::{AXES, Gamepad, Sample};
    use ndms_project::{MIDI_MAP_SIDECAR, ProjectDocument};
    use ndms_session::LaunchSource;
    use serde_json::json;

    use super::*;
    use crate::midi_monitor::{
        Controller, TestPort,
        controller::PACKET_LIMIT,
        gamepad,
        mapping::{LearnTarget, Parameter, Port},
    };
    use crate::{Action, record::RecordingAction, studio::StudioPlayback};

    fn session() -> ProjectSession {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["sceneCount"] = json!(4);
        manifest["tracks"] = json!([
            {"type": 1, "name": "Keys", "sessionSlots": [
                {"scene": 0, "name": "Gate", "launchMode": 1, "velocityAmount": 0.75, "notes": []},
                {"scene": 1, "name": "Repeat", "launchMode": 3, "notes": []}
            ], "sessionNoStop": [3]},
            {"type": 1, "name": "Other"}
        ]);
        manifest["session"] = json!({"scenes":[{"index":0,"name":"Intro"}]});
        ProjectSession::new(document.with_manifest(manifest).unwrap())
    }

    fn midi(
        controller: &mut Controller,
        context: &Context,
        session: &ProjectSession,
        packets: &[[u8; 3]],
        enabled: bool,
        recording: Option<LaunchTarget>,
    ) -> (Vec<Command>, Vec<Edge>) {
        controller.test.as_mut().unwrap().queued.extend(packets);
        let (commands, _, launches, _) = controller.poll_with_hosted(
            context,
            (Some(session), None),
            (enabled, false),
            (None, None),
            &mut |_, _, _, _| {},
            Some((recording.as_slice(), &mut { PACKET_LIMIT })),
        );
        (commands, launches)
    }

    #[test]
    fn launch_and_explicit_mixer_binding_share_midi_input() {
        let mut session = session();
        let track = session.track_id(0).unwrap();
        let context = Context::default();
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 1,
            name: "Synthetic MIDI".into(),
        });
        controller.test = Some(TestPort::default());
        controller.sync_project(Some(&session));
        let packets = [[0x90, 60, 120], [0x80, 60, 0]];
        controller.learn_target(LearnTarget::Fixed(track, Parameter::Mute));
        let (learn, _) = midi(&mut controller, &context, &session, &packets, true, None);
        assert!(learn.is_empty());
        let (bound, _) = midi(&mut controller, &context, &session, &packets, true, None);
        assert_eq!(bound.len(), 1);
        session
            .apply_manual(
                session.stamp(),
                &[Command::SetSessionLaunchMapping {
                    target: LaunchTarget::Scene(0),
                    mapping: Some(LaunchMapping::new(LaunchSource::Note {
                        channel: 0,
                        number: 60,
                    })),
                }],
            )
            .unwrap();
        let (both, edges) = midi(&mut controller, &context, &session, &packets, true, None);
        assert_eq!(edges.len(), 1);
        assert_eq!(both, bound);
    }

    #[test]
    fn midi_launch_learn_survives_history_and_reopening_with_its_original_sidecar_identity() {
        let mut session = session();
        let track = session.track_id(0).unwrap();
        let target = LaunchTarget::Slot { track, scene: 0 };
        let context = Context::default();
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 1,
            name: "Synthetic MIDI".into(),
        });
        controller.test = Some(TestPort::default());
        controller.sync_project(Some(&session));
        controller.learn_target(LearnTarget::Session(Learn {
            stamp: session.stamp(),
            target,
        }));
        let (commands, edges) = midi(
            &mut controller,
            &context,
            &session,
            &[[0x90, 60, 120], [0x80, 60, 0]],
            true,
            None,
        );
        assert!(
            edges.is_empty(),
            "moving a control to learn it must not launch"
        );
        session.apply_manual(session.stamp(), &commands).unwrap();
        assert!(session.is_dirty());

        let packets = [[0x90, 60, 31], [0x90, 60, 80], [0x80, 60, 10]];
        let (_, edges) = midi(&mut controller, &context, &session, &packets, true, None);
        assert_eq!(edges.len(), 2);
        assert!(matches!(
            launch_action(&session, edges[0], false, None),
            Some(Action::Studio(StudioPlayback::LaunchSlotWithVelocity { track: id, scene: 0, velocity: 15997 }))
            if id == track
        ));
        assert!(matches!(
            launch_action(&session, edges[1], false, None),
            Some(Action::Studio(StudioPlayback::ReleaseSlot { track: id, scene: 0 })) if id == track
        ));

        session.undo(session.stamp()).unwrap();
        assert!(
            midi(&mut controller, &context, &session, &packets, true, None)
                .1
                .is_empty()
        );
        session.redo(session.stamp()).unwrap();
        session
            .apply_manual(
                session.stamp(),
                &[Command::MoveSessionScene { from: 1, to: 0 }],
            )
            .unwrap();
        let (_, moved) = midi(&mut controller, &context, &session, &packets, true, None);
        assert_eq!(moved[0].target, target);
        let current =
            crate::song::array(&session.document().manifest()["tracks"][0]["sessionSlots"])
                .iter()
                .find(|clip| clip["scene"] == 0)
                .unwrap();
        assert_eq!(current["name"], "Repeat");
        assert!(matches!(
            launch_action(&session, moved[1], false, None),
            Some(Action::Studio(StudioPlayback::ReleaseSlot { .. }))
        ));

        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("learn.nota");
        let saved = ndms_storage::save_as(session.document(), &bundle).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(bundle.join(MIDI_MAP_SIDECAR)).unwrap()).unwrap();
        assert_eq!(raw[0]["Kind"], 25);
        assert_eq!(raw[0]["TrackIndex"], 0);
        assert_eq!(raw[0]["ParamIndex"], 0);
        assert_eq!(raw[0]["Number"], 60);
        session.mark_saved_as(saved).unwrap();
        let mut reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let fresh_track = reopened.track_id(0).unwrap();
        let mapping = LaunchMapping::new(LaunchSource::Note {
            channel: 0,
            number: 60,
        });
        assert_eq!(
            reopened.launch_mappings().collect::<Vec<_>>(),
            [(
                LaunchTarget::Slot {
                    track: fresh_track,
                    scene: 0
                },
                mapping
            )]
        );
        assert!(
            midi(&mut controller, &context, &reopened, &packets, true, None)
                .1
                .is_empty()
        );
        let (_, reopened_edges) = midi(&mut controller, &context, &reopened, &packets, true, None);
        assert_eq!(
            reopened_edges[0].target,
            LaunchTarget::Slot {
                track: fresh_track,
                scene: 0
            }
        );
        assert_ne!(fresh_track, track);

        reopened
            .apply_manual(
                reopened.stamp(),
                &[Command::DeleteTrack { track: fresh_track }],
            )
            .unwrap();
        assert!(
            midi(&mut controller, &context, &reopened, &packets, true, None)
                .1
                .is_empty()
        );
        assert!(reopened.launch_mappings().next().is_none());
        let removed = temp.path().join("removed.nota");
        let saved_without_track = ndms_storage::save_as(reopened.document(), &removed).unwrap();
        assert!(
            ProjectSession::new(saved_without_track)
                .launch_mappings()
                .next()
                .is_none()
        );
    }

    #[test]
    fn midi_learn_cutoff_preserves_release_of_a_held_gate() {
        let ctx = Context::default();
        let mut session = session();
        let track = session.track_id(0).unwrap();
        let gate = LaunchTarget::Slot { track, scene: 0 };
        let scene = LaunchTarget::Scene(0);
        session
            .apply_manual(
                session.stamp(),
                &[(gate, 60), (scene, 61)].map(|(target, number)| {
                    Command::SetSessionLaunchMapping {
                        target,
                        mapping: Some(LaunchMapping::new(LaunchSource::Note {
                            channel: 0,
                            number,
                        })),
                    }
                }),
            )
            .unwrap();
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 1,
            name: "Synthetic MIDI".into(),
        });
        controller.test = Some(TestPort::default());
        midi(&mut controller, &ctx, &session, &[], true, None);
        let (_, press) = midi(
            &mut controller,
            &ctx,
            &session,
            &[[0x90, 60, 100]],
            true,
            None,
        );
        assert!(matches!(
            launch_action(&session, press[0], false, None),
            Some(Action::Studio(StudioPlayback::LaunchSlotWithVelocity {
                scene: 0,
                ..
            }))
        ));

        let learn_target = LaunchTarget::Scene(3);
        controller.learn_target(LearnTarget::Session(Learn {
            stamp: session.stamp(),
            target: learn_target,
        }));
        controller.test.as_mut().unwrap().timestamp = Some(1);
        let (commands, edges) = midi(
            &mut controller,
            &ctx,
            &session,
            &[[0x80, 60, 0], [0x90, 61, 100]],
            true,
            None,
        );
        assert!(commands.is_empty());
        assert_eq!(edges.len(), 1);
        assert!(matches!(
            launch_action(&session, edges[0], false, None),
            Some(Action::Studio(StudioPlayback::ReleaseSlot { scene: 0, .. }))
        ));
        controller.test.as_mut().unwrap().timestamp = None;
        let (commands, edges) = midi(
            &mut controller,
            &ctx,
            &session,
            &[[0x90, 62, 100]],
            true,
            None,
        );
        assert!(edges.is_empty());
        session.apply_manual(session.stamp(), &commands).unwrap();
        assert!(
            session
                .launch_mappings()
                .any(|(target, mapping)| target == learn_target
                    && mapping.source
                        == (LaunchSource::Note {
                            channel: 0,
                            number: 62
                        }))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn disconnected_gamepad_cannot_launch_while_another_pad_stays_held() {
        use std::time::{Duration, Instant};

        let ctx = Context::default();
        let mut session = session();
        let mut manifest = session.document().manifest().clone();
        manifest["session"]["launchQuant"] = json!(0.0);
        manifest["tracks"][0]["sessionSlots"] = json!([
            {"scene": 0, "lengthBeats": 4.0, "launchMode": 0, "notes": []},
            {"scene": 1, "lengthBeats": 4.0, "launchMode": 2, "notes": []},
        ]);
        manifest["tracks"][1]["sessionSlots"] = json!([
            {"scene": 3, "lengthBeats": 4.0, "launchMode": 1, "notes": []},
        ]);
        session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
        let track_a = session.track_id(0).unwrap();
        let track_b = session.track_id(1).unwrap();
        let mappings = [
            (LaunchTarget::Scene(2), 1),
            (
                LaunchTarget::Slot {
                    track: track_a,
                    scene: 0,
                },
                1,
            ),
            (
                LaunchTarget::Slot {
                    track: track_a,
                    scene: 1,
                },
                1,
            ),
            (
                LaunchTarget::Slot {
                    track: track_b,
                    scene: 3,
                },
                2,
            ),
        ];
        session
            .apply_manual(
                session.stamp(),
                &mappings.map(|(target, button)| Command::SetSessionLaunchMapping {
                    target,
                    mapping: Some(LaunchMapping::new(LaunchSource::Gamepad(button))),
                }),
            )
            .unwrap();

        let mut app = crate::Desktop::empty(None, Vec::new());
        app.settings.current.gamepad_enabled = true;
        app.workspace = Some(crate::Workspace::new(
            session.document().clone(),
            &ctx,
            false,
        ));
        let ws = app.workspace.as_mut().unwrap();
        let track_a = ws.session.track_id(0).unwrap();
        let track_b = ws.session.track_id(1).unwrap();
        let mut gamepad = Gamepad::default();
        let mut time = 0;
        let mut frame =
            |app: &mut crate::Desktop, a: Option<[bool; 2]>, b: bool, receiving: bool| {
                let pads: Vec<_> = [(1, c"A", a), (2, c"B", Some([false, b]))]
                    .into_iter()
                    .filter_map(|(token, name, pressed)| {
                        let mut buttons = [false; 12];
                        buttons[..2].copy_from_slice(&pressed?);
                        Some(Sample {
                            token,
                            name,
                            buttons,
                            axes: [0.0; AXES],
                        })
                    })
                    .collect();
                time += 1_000_000;
                gamepad.sample(&pads, time);
                let (_, commands, launches, _) = app.midi_monitor.map_gamepads(
                    &ctx,
                    &gamepad.poll(),
                    app.workspace.as_ref().map(|ws| &ws.session),
                    None,
                    (true, false, receiving, &[]),
                    &mut app.device_editor,
                );
                assert!(commands.is_empty());
                for edge in launches {
                    app.controller_launch(&ctx, edge);
                }
                app.sync_mapped_session_sources();
            };
        let wait = |app: &mut crate::Desktop,
                    done: &dyn Fn(&crate::Desktop, &[StudioPlayback]) -> bool| {
            let end = Instant::now() + Duration::from_secs(3);
            let mut launches = Vec::new();
            loop {
                let ws = app.workspace.as_mut().unwrap();
                app.playback.tick(
                    &ctx,
                    &mut ws.session,
                    &ws.song.tempo,
                    64.0,
                    Default::default(),
                    |action| {
                        launches.push(action);
                    },
                );
                if done(app, &launches) {
                    return launches;
                }
                assert!(
                    Instant::now() < end,
                    "software clock did not advance: {launches:?}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let flush = |app: &mut crate::Desktop| {
            app.playback
                .flush_mapped_session(&app.workspace.as_ref().unwrap().session)
                .unwrap();
        };
        app.playback
            .prepare_test_output(&ctx, &ws.session, None)
            .unwrap();
        wait(&mut app, &|app, _| {
            app.playback
                .studio_ready(&app.workspace.as_ref().unwrap().session)
        });
        app.playback.replace_project();

        let rest = Some([false, false]);
        let launch = Some([true, false]);
        let gate = Some([false, true]);
        frame(&mut app, rest, false, true);
        frame(&mut app, launch, true, true);
        assert!(app.playback.connecting_output());
        frame(&mut app, None, true, true);
        frame(&mut app, launch, true, true);
        wait(&mut app, &|app, launches| {
            assert!(launches.is_empty());
            app.playback
                .studio_ready(&app.workspace.as_ref().unwrap().session)
        });
        flush(&mut app);
        let b = StudioPlayback::LaunchSlotWithVelocity {
            track: track_b,
            scene: 3,
            velocity: u16::MAX,
        };
        assert_eq!(wait(&mut app, &|_, launches| launches.contains(&b)), [b]);

        frame(&mut app, rest, true, true);
        frame(&mut app, launch, true, true);
        let a = StudioPlayback::LaunchSlotWithVelocity {
            track: track_a,
            scene: 1,
            velocity: u16::MAX,
        };
        assert!(
            wait(&mut app, &|_, launches| launches.contains(&a))
                .contains(&StudioPlayback::LaunchScene(2))
        );

        frame(&mut app, rest, false, true);
        app.playback.replace_project();
        frame(&mut app, launch, true, true);
        assert!(app.playback.connecting_output());
        wait(&mut app, &|app, launches| {
            assert!(launches.is_empty());
            app.playback
                .studio_ready(&app.workspace.as_ref().unwrap().session)
        });
        frame(&mut app, launch, true, false);
        frame(&mut app, launch, true, true);
        flush(&mut app);
        assert!(!app.playback.playing);

        for graph_ready in [false, true] {
            frame(&mut app, rest, false, true);
            app.playback.replace_project();
            frame(&mut app, gate, false, true);
            assert!(app.playback.connecting_output());
            frame(&mut app, gate, true, true);
            if graph_ready {
                wait(&mut app, &|app, launches| {
                    assert!(launches.is_empty());
                    app.playback
                        .studio_ready(&app.workspace.as_ref().unwrap().session)
                });
            }
            frame(&mut app, rest, true, true);
            assert!(!app.playback.connecting_output());
            flush(&mut app);
            assert!(!app.playback.playing);
        }
    }

    #[test]
    fn gamepad_launch_learns_a_scene_and_only_the_owning_take_can_be_stopped() {
        let mut session = session();
        let mut controller = Controller::default();
        let mut gamepad = Gamepad::default();
        let mut now = ndms_io::midi_host_time();
        let mut frame = |controller: &mut Controller,
                         session: &ProjectSession,
                         button: bool,
                         editing: bool,
                         recording: Option<LaunchTarget>| {
            // Learn starts on the host clock, which runs on between two frames.
            now = ndms_io::midi_host_time().max(now + 1_000_000);
            let mut buttons = [false; 12];
            buttons[0] = button;
            gamepad.sample(
                &[Sample {
                    token: 7,
                    name: c"Virtual",
                    buttons,
                    axes: [0.0; AXES],
                }],
                now,
            );
            let (_, mut edits) = controller.gamepad_frame(
                &gamepad.poll(),
                gamepad::Routing {
                    session: Some(session),
                    selected: None,
                    surface: None,
                    editing,
                    writing_parameters: false,
                    receiving: true,
                },
                recording.as_slice(),
            );
            let launches = std::mem::take(&mut edits.launches);
            (edits.commands(), launches)
        };
        frame(&mut controller, &session, false, true, None);
        frame(&mut controller, &session, false, true, None);
        controller.learn_target(LearnTarget::Session(Learn {
            stamp: session.stamp(),
            target: LaunchTarget::Scene(0),
        }));
        let (commands, edges) = frame(&mut controller, &session, true, true, None);
        assert!(edges.is_empty());
        session.apply_manual(session.stamp(), &commands).unwrap();
        assert_eq!(label(&session, LaunchTarget::Scene(0)), "Launch · Intro");
        assert!(
            frame(&mut controller, &session, false, true, None)
                .1
                .is_empty()
        );
        let (_, edges) = frame(&mut controller, &session, true, true, None);
        assert_eq!(edges.len(), 1);
        assert!(matches!(
            launch_action(&session, edges[0], false, None),
            Some(Action::Studio(StudioPlayback::LaunchScene(0)))
        ));
        assert!(
            frame(&mut controller, &session, false, true, None)
                .1
                .is_empty()
        );

        controller.learn_target(LearnTarget::Fixed(
            session.track_id(0).unwrap(),
            Parameter::Mute,
        ));
        let (learn, edges) = frame(&mut controller, &session, true, true, None);
        assert!(learn.is_empty() && edges.is_empty());
        frame(&mut controller, &session, false, true, None);
        let (both, edges) = frame(&mut controller, &session, true, true, None);
        assert_eq!(edges.len(), 1);
        assert_eq!(both.len(), 1, "explicit gamepad binding was suppressed");
        frame(&mut controller, &session, false, true, None);

        // An empty slot learns the same physical control independently of the scene.
        let track = session.track_id(0).unwrap();
        let target = LaunchTarget::Slot { track, scene: 2 };
        session
            .apply_manual(
                session.stamp(),
                &[Command::SetSessionLaunchMapping {
                    target,
                    mapping: Some(LaunchMapping::new(LaunchSource::Gamepad(1))),
                }],
            )
            .unwrap();
        let (_, edges) = frame(&mut controller, &session, true, true, None);
        let press = *edges.iter().find(|edge| edge.target == target).unwrap();
        assert!(
            matches!(launch_action(&session, press, false, None), Some(Action::Studio(StudioPlayback::StopSlot(id))) if id == track)
        );
        assert!(
            launch_action(
                &session,
                Edge {
                    target: LaunchTarget::Slot { track, scene: 3 },
                    ..press
                },
                false,
                None
            )
            .is_none()
        );
        assert!(
            launch_action(
                &session,
                press,
                true,
                Some(LaunchTarget::Slot { track, scene: 1 })
            )
            .is_none()
        );
        frame(&mut controller, &session, false, true, None);
        let (_, edges) = frame(&mut controller, &session, true, false, Some(target));
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].target, target);
        assert!(matches!(
            launch_action(&session, edges[0], true, Some(target)),
            Some(Action::Recording(RecordingAction::StopSlot(target))) if target == track
        ));
        assert!(
            launch_action(
                &session,
                Edge {
                    kind: EdgeKind::Release { last_holder: true },
                    ..press
                },
                false,
                None
            )
            .is_none()
        );
        session
            .apply_manual(session.stamp(), &[Command::SetArmed { track, value: true }])
            .unwrap();
        assert!(matches!(
            launch_action(&session, Edge { stamp: session.stamp(), ..press }, false, None),
            Some(Action::Recording(RecordingAction::RecordSlot { track: id, scene: 2 })) if id == track
        ));
    }
    #[test]
    fn f1037_gate_and_repeat_follow_midi_press_release_and_reopened_assignments() {
        for note_scene in 0..=1 {
            check_midi_release(note_scene);
        }
    }

    fn check_midi_release(note_scene: usize) {
        use crate::midi_monitor::profiles::{Catalog, ProfileFiles};
        let ctx = Context::default();
        let mut session = session();
        let track = session.track_id(0).unwrap();
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 1,
            name: "Synthetic MIDI".into(),
        });
        controller.test = Some(TestPort::default());
        controller.sync_project(Some(&session));
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("synthetic.json");
        std::fs::write(
            &profile,
            json!({
                "format":1, "id":"synthetic.session", "name":"Synthetic", "pickup":false,
                "match":{"portNames":["Synthetic MIDI"]},
                "controls":[{"role":"fader","index":1,"message":"cc14","channel":2,"number":7}]
            })
            .to_string(),
        )
        .unwrap();
        let mut files = ProfileFiles::default();
        files.select(vec![profile]);
        controller.rematch_profile(&Catalog::load(&files));
        // The same poll carries both halves of the automatic fader. Once Learn takes
        // the low byte, the high byte must not also produce a volume command.
        let cc14 = [[0xb1, 39, 100], [0xb1, 7, 2]];
        let (commands, _) = midi(&mut controller, &ctx, &session, &cc14, true, None);
        assert!(matches!(commands.as_slice(), [Command::SetVolume { .. }]));
        let note = [[0x91, 62, 65]];
        for (scene, packets) in [
            (note_scene, note.as_slice()),
            (1 - note_scene, cc14.as_slice()),
        ] {
            let target = LaunchTarget::Slot { track, scene };
            controller.learn_target(LearnTarget::Session(Learn {
                stamp: session.stamp(),
                target,
            }));
            let (commands, edges) = midi(&mut controller, &ctx, &session, packets, true, None);
            assert!(edges.is_empty());
            assert_eq!(commands.len(), 1);
            session.apply_manual(session.stamp(), &commands).unwrap();
            session.undo(session.stamp()).unwrap();
            assert!(!session.launch_mappings().any(|(t, _)| t == target));
            session.redo(session.stamp()).unwrap();
            assert!(session.launch_mappings().any(|(t, _)| t == target));
        }
        let path = temp.path().join("slots.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let track = reopened.track_id(0).unwrap();
        controller.sync_project(Some(&reopened));
        let (commands, edges) = midi(
            &mut controller,
            &ctx,
            &reopened,
            &[
                [0x91, 62, 65],
                [0x91, 62, 77],
                [0x81, 62, 0],
                [0x91, 62, 0],
                [0xb1, 39, 100],
                [0xb1, 39, 120],
                [0xb1, 39, 32],
                [0xb1, 39, 0],
            ],
            true,
            None,
        );
        assert!(commands.is_empty());
        assert_eq!(edges.len(), 4);
        for (scene, pair) in [note_scene, 1 - note_scene]
            .into_iter()
            .zip(edges.chunks_exact(2))
        {
            let expected = if scene == note_scene {
                (65.0_f64 / 127. * 65535.).round() as u16
            } else {
                u16::MAX
            };
            assert!(matches!(launch_action(&reopened,pair[0],false,None),
                Some(Action::Studio(StudioPlayback::LaunchSlotWithVelocity {track:t,scene:s,velocity}))
                    if t==track && s==scene && velocity==expected));
            assert!(matches!(launch_action(&reopened,pair[1],false,None),
                Some(Action::Studio(StudioPlayback::ReleaseSlot {track:t,scene:s}))
                    if t==track && s==scene));
        }
    }
}
