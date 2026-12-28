// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_session::{Command, ProjectSession, TrackId};

pub(crate) mod cue_learn;
pub(crate) mod tool_learn;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod gamepad;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod hosted;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mapping;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod session_launch;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use controller::*;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod controller;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mcp;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod profiles;

#[derive(Default)]
pub(crate) struct GamepadActivity {
    pub buttons: std::collections::BTreeMap<(ndms_io::gamepad::PadId, i32), String>,
    pub axes: std::collections::BTreeMap<ndms_io::gamepad::PadId, String>,
}

#[derive(Default)]
pub struct Monitor {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller: Controller,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    simulated: std::collections::BTreeMap<String, Controller>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profile_files: profiles::ProfileFiles,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profiles: profiles::Catalog,
}

impl Monitor {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) const PACKET_LIMIT: usize = controller::PACKET_LIMIT;

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn take_profile_action(&mut self) -> Option<(profiles::ProfileAction, u64)> {
        self.controller.profile_action.take()
    }

    pub(crate) fn end_automation_pass(&mut self) {
        // A delayed pre-stop CC must not become a second, manual edit after Stop.
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.advance_cutoff();
    }

    pub fn load(_storage: Option<&dyn eframe::Storage>) -> Self {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return Self {
            controller: Controller::load(_storage),
            ..Self::default()
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Self::default()
    }

    pub fn save(&self, _storage: &mut dyn eframe::Storage) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.save(_storage);
    }

    pub(crate) fn project_saved(&mut self, _session: &ProjectSession) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.project_saved(_session);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn invalidate_device_locations(&mut self, session: &ProjectSession) {
        self.controller
            .preferences
            .invalidate_device_locations(session);
    }

    pub(crate) fn show_mappings(
        &mut self,
        ui: &mut eframe::egui::Ui,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.sync_project(Some(session));
            eframe::egui::ScrollArea::vertical()
                .id_salt("browser-midi-map")
                .show(ui, |ui| {
                    self.controller.mapping_ui(ui, Some(session), selected);
                    self.controller.session_mapping_ui(ui, Some(session));
                });
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = (session, selected);
            ui.label("MIDI Learn is unavailable on this platform.");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn show(
        &mut self,
        ui: &mut eframe::egui::Ui,
        inventory: &ndms_io::MidiInventory,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        self.controller.show(ui, inventory, session, selected);
        self.controller.rematch_profile(&self.profiles);
        ui.collapsing("Controller profiles", |ui| {
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Choose profile JSON files…").clicked() {
                    picked = rfd::FileDialog::new()
                        .set_title("Choose controller profile files")
                        .add_filter("Controller profiles", &["json"])
                        .pick_files();
                }
                if self.profile_files.count() > 0 {
                    if ui.button("Reload profiles").clicked() {
                        self.reload_profiles(|| true);
                    }
                    if ui.button("Clear selected files").clicked() {
                        picked = Some(Vec::new());
                    }
                    ui.label(format!("{} selected", self.profile_files.count()));
                }
            });
            if let Some(paths) = picked {
                self.select_profile_files(paths);
            }
            if self.controller.input_connected() {
                self.profiles
                    .show_assignment(ui, &mut self.controller.profile);
                self.controller.rematch_profile(&self.profiles);
            }
            for warning in &self.profiles.warnings {
                ui.label(warning);
            }
        });
        for (name, controller) in &mut self.simulated {
            ui.collapsing(format!("Test controller · {name}"), |ui| {
                self.profiles.show_assignment(ui, &mut controller.profile);
                controller.rematch_profile(&self.profiles);
                controller.mapping_ui(ui, session, selected);
            });
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn select_profile_files(&mut self, files: Vec<std::path::PathBuf>) {
        self.profile_files.select(files);
        self.reload_profiles(|| true);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn profile_scope(&self) -> Option<u64> {
        self.profile_files.scope()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn reload_profiles(
        &mut self,
        still_approved: impl FnOnce() -> bool,
    ) -> Option<serde_json::Value> {
        let profiles = profiles::Catalog::load(&self.profile_files);
        if !still_approved() {
            return None;
        }
        self.controller.rematch_profile(&profiles);
        for controller in self.simulated.values_mut() {
            controller.rematch_profile(&profiles);
        }
        let response = profiles.response();
        self.profiles = profiles;
        Some(response)
    }

    pub(crate) fn prepare_tool_learn(&self, ctx: &Context, target: Option<tool_learn::Pick>) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let target = target.filter(|_| self.controller.learn_input_available());
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let target = target.filter(|_| false);
        tool_learn::prepare(ctx, target);
    }

    pub(crate) fn prepare_hosted_card(
        &mut self,
        _ctx: &Context,
        _session: Option<&ProjectSession>,
    ) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.sync_project(_session);
            hosted::prepare_card(_ctx, self.controller.card_controls(_session));
            cue_learn::prepare(
                _ctx,
                _session
                    .filter(|_| self.controller.learn_input_available())
                    .map(ProjectSession::stamp),
            );
            session_launch::prepare(
                _ctx,
                self.controller.learn_session && self.controller.learn_input_available(),
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn map_gamepads(
        &mut self,
        ctx: &Context,
        poll: &ndms_io::gamepad::Poll,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
        (editing, writing_parameters, receiving, recording): (
            bool,
            bool,
            bool,
            &[ndms_session::LaunchTarget],
        ),
        editor: &mut crate::devices_editor::DeviceEditor,
    ) -> (
        GamepadActivity,
        Vec<Command>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        if poll.devices.is_empty() && poll.events.is_empty() && !self.controller.has_gamepad_state()
        {
            return (
                GamepadActivity::default(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let surface = session
            .filter(|_| editing)
            .and_then(|session| editor.hosted_midi_surface(session));
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let surface: Option<hosted::Surface<'_>> = None;
        self.controller.drop_stale_tool_learn(ctx);
        let (activity, mut edits) = self.controller.gamepad_frame(
            poll,
            gamepad::Routing {
                session,
                selected,
                surface: surface.as_ref(),
                editing,
                writing_parameters,
                receiving,
            },
            recording,
        );
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if editing
            && !edits.hosted.is_empty()
            && let Some(session) = session
        {
            editor.stage_hosted_midi(
                ctx,
                session,
                std::mem::take(&mut edits.hosted).into_values().collect(),
            );
        }
        let launches = std::mem::take(&mut edits.launches);
        let tools = std::mem::take(&mut edits.tools);
        edits.read_latches(ctx, session);
        (activity, edits.commands_for(session), launches, tools)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn poll_hosted(
        &mut self,
        ctx: &Context,
        (session, selected): (Option<&ProjectSession>, Option<TrackId>),
        (enabled, writing_parameters, recording, budget): (
            bool,
            bool,
            &[ndms_session::LaunchTarget],
            &mut usize,
        ),
        profile_actions_enabled: bool,
        _editor: &mut crate::devices_editor::DeviceEditor,
        mut incoming: impl FnMut(bool, u8, u8, u8),
    ) -> (
        Vec<Command>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        self.controller.profile_actions_enabled = profile_actions_enabled;
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            let surface = session
                .filter(|_| enabled)
                .and_then(|session| _editor.hosted_midi_surface(session));
            let (mut commands, edits, launches, tools) = self.controller.poll_with_hosted(
                ctx,
                (session, selected),
                (enabled, writing_parameters),
                (surface.as_ref(), hosted::take_intent(ctx)),
                &mut incoming,
                Some((recording, budget)),
            );
            if let Some(session) = session.filter(|_| enabled) {
                _editor.stage_hosted_midi(ctx, session, edits);
            }
            if self.controller.profile_action.is_none() {
                for controller in self.simulated.values_mut() {
                    commands.extend(
                        controller
                            .poll_with_hosted(
                                ctx,
                                (session, selected),
                                (enabled, writing_parameters),
                                (None, None),
                                &mut |_, _, _, _| {},
                                None,
                            )
                            .0,
                    );
                }
            }
            (commands, launches, tools)
        }
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let (commands, _, launches, tools) = self.controller.poll_with_hosted(
                ctx,
                (session, selected),
                (enabled, writing_parameters),
                (None, None),
                &mut incoming,
                Some((recording, budget)),
            );
            (commands, launches, tools)
        }
    }

    #[cfg(any(
        test,
        not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))
    ))]
    pub fn poll(
        &mut self,
        _ctx: &Context,
        _session: Option<&ProjectSession>,
        _selected: Option<TrackId>,
        _enabled: bool,
        mut _incoming: impl FnMut(bool, u8, u8, u8),
    ) -> Vec<Command> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            let mut commands =
                self.controller
                    .poll(_ctx, _session, _selected, _enabled, &mut _incoming);
            // A remote simulation must not trigger a locally approved listener.
            for controller in self.simulated.values_mut() {
                commands.extend(controller.poll(
                    _ctx,
                    _session,
                    _selected,
                    _enabled,
                    &mut |_, _, _, _| {},
                ));
            }
            commands
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Vec::new()
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl crate::Desktop {
    pub(crate) fn dispatch_ordered_profile_action(
        &mut self,
        ctx: &Context,
        action: profiles::ProfileAction,
        timestamp: u64,
    ) {
        self.midi_monitor.controller.applying_profile_at = Some(timestamp);
        self.dispatch_profile_action(ctx, action);
        self.midi_monitor.controller.applying_profile_at = None;
    }

    fn dispatch_profile_action(&mut self, ctx: &Context, action: profiles::ProfileAction) {
        use crate::{
            Action, View,
            record::RecordingAction,
            studio::{self, SessionSelection},
        };
        use profiles::ProfileAction::*;

        if !self.controller_launch_available()
            || self.recording.busy() && !matches!(action, Stop | Record | ToggleSlot)
        {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        if self.view == View::Session {
            self.studio.follow_clip_revision(&workspace.session);
        }
        let position = self.playback.beat;
        let action = match action {
            Play if !self.playback.playing => Action::PlayStop,
            Stop => Action::Stop,
            Record => Action::Recording(RecordingAction::Toggle),
            Loop => Action::PanelCommands(
                workspace.session.stamp(),
                vec![
                    workspace
                        .arrangement
                        .keyboard_loop(&workspace.session, &workspace.song),
                ],
            ),
            Bar(direction) => {
                let meter = &workspace.song.meter;
                let bar = meter.bar_at_beat(position);
                let target = if direction > 0 {
                    bar.saturating_add(1)
                } else if position - meter.beat_at_bar(bar) > 1e-6 {
                    bar
                } else {
                    bar.saturating_sub(1)
                };
                Action::Seek(meter.beat_at_bar(target))
            }
            Track(direction) => {
                let (order, selection) = if self.view == View::Session {
                    (
                        self.studio.controller_track_order(ctx, &workspace.session),
                        self.studio.session_selection(&workspace.session),
                    )
                } else {
                    (
                        workspace
                            .arrangement
                            .controller_track_order(&workspace.session, &workspace.song),
                        None,
                    )
                };
                let (scene, selected) = match selection {
                    Some(SessionSelection::Slot { track, scene }) => (scene, Some(track)),
                    Some(SessionSelection::Scene(_)) if direction < 0 => return,
                    Some(SessionSelection::Scene(scene)) => (scene, None),
                    None => (0, workspace.selected_track()),
                };
                let current = selected
                    .and_then(|track| order.iter().position(|&candidate| candidate == track));
                if self.view == View::Session && current == Some(0) && direction < 0 {
                    self.studio
                        .set_session_selection(&workspace.session, SessionSelection::Scene(scene));
                    ctx.request_repaint();
                    return;
                }
                let target =
                    current.map_or(Some(0), |index| index.checked_add_signed(direction.into()));
                let Some(&track) = target.and_then(|index| order.get(index)) else {
                    return;
                };
                let Some(index) = workspace.session.track_index(track) else {
                    return;
                };
                self.midi_monitor.controller.profile.follow_track(index);
                self.dispatch(Action::SelectTrack(track), ctx);
                if let Some(workspace) = self.workspace.as_mut() {
                    workspace.arrangement.reveal_track(track);
                    if self.view == View::Session {
                        self.studio.set_session_selection(
                            &workspace.session,
                            SessionSelection::Slot { track, scene },
                        );
                    }
                }
                ctx.request_repaint();
                return;
            }
            Jog(steps) if self.view == View::Session => {
                let move_scene = |scene: usize| {
                    scene
                        .saturating_add_signed(isize::from(steps.clamp(-8, 8)))
                        .min(studio::scene_count(&workspace.session).saturating_sub(1))
                };
                let target = match self.studio.session_selection(&workspace.session) {
                    Some(SessionSelection::Slot { track, scene }) => SessionSelection::Slot {
                        track,
                        scene: move_scene(scene),
                    },
                    Some(SessionSelection::Scene(scene)) => {
                        SessionSelection::Scene(move_scene(scene))
                    }
                    None => {
                        let Some(track) = workspace.selected_track() else {
                            return;
                        };
                        SessionSelection::Slot {
                            track,
                            scene: move_scene(0),
                        }
                    }
                };
                self.studio
                    .set_session_selection(&workspace.session, target);
                ctx.request_repaint();
                return;
            }
            ToggleSlot if self.view == View::Session => {
                self.toggle_profile_session_selection(ctx);
                return;
            }
            Jog(steps) if !self.playback.playing => {
                Action::Seek((position + f64::from(steps) * 0.25).max(0.0))
            }
            Undo => Action::Undo,
            Redo => Action::Redo,
            Metronome => Action::ToggleMetronome,
            TapTempo => Action::TapTempo(ctx.input(|input| input.time)),
            _ => return,
        };
        self.dispatch(action, ctx);
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn listeners_receive_enabled_controller_input_and_ignore_simulators() {
    let ctx = Context::default();
    let session = ProjectSession::new(ndms_project::ProjectDocument::new());
    let mut monitor = Monitor::default();
    let packets = || {
        let mut test = TestPort::default();
        test.queued
            .extend([[0x9f, 60, 95], [0x8f, 60, 42], [0xb0, 7, 41]]);
        test
    };
    monitor.controller.test = Some(packets());
    monitor.poll(&ctx, Some(&session), None, false, |_, _, _, _| {
        panic!("disabled")
    });
    monitor.controller.test = Some(packets());
    let simulated = monitor.simulated.entry("example".into()).or_default();
    simulated.test = Some(packets());
    let mut messages = Vec::new();
    monitor.poll(&ctx, Some(&session), None, true, |n, c, k, v| {
        messages.push((n, c, k, v))
    });
    assert_eq!(
        messages,
        [(true, 15, 60, 95), (true, 15, 60, 0), (false, 0, 7, 41)]
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_bundled_profiles_map_synthetic_faders_and_release_launchkey() {
    use ndms_mcp::ControllerAction;
    use serde_json::{Value, json};

    let ctx = Context::default();
    let mut monitor = Monitor::default();
    let mut session = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"masterVolume": 0.0},
                "tracks": [{"type": 0, "volume": 0.0}]
            }))
            .unwrap(),
    );
    let catalog = monitor
        .mcp(&ControllerAction::Profiles, &session, None)
        .unwrap();
    assert_eq!(catalog["warnings"], json!([]));

    for (port, id, packets, key, expected) in [
        (
            "MiniLab 3 MIDI",
            "arturia.minilab-3",
            vec![[0xb0, 14, 0], [0xb0, 14, 41]],
            "/tracks/0/volume",
            41,
        ),
        (
            "KL Essential 61 mk3 MIDI",
            "arturia.keylab-essential-61-mk3-daw",
            vec![[0xb0, 105, 41], [0xb0, 105, 71]],
            "/tracks/0/volume",
            71,
        ),
        (
            "Launchkey MK3 49 LKMK3 DAW Out",
            "novation.launchkey-mk3",
            vec![[0xbf, 61, 0], [0xbf, 61, 101]],
            "/transport/masterVolume",
            101,
        ),
    ] {
        assert!(
            catalog["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|profile| {
                    profile["id"] == id
                        && profile["origin"] == "shipped"
                        && profile["source"]
                            .as_str()
                            .unwrap()
                            .contains("Nota DAW ea4778c2")
                })
        );
        let uid = format!("test:{port}");
        let inject = ControllerAction::Inject {
            port: port.into(),
            packets,
        };
        assert_eq!(monitor.mcp(&inject, &session, None).unwrap(), uid);
        let list = monitor
            .mcp(&ControllerAction::Controllers, &session, None)
            .unwrap();
        let controller = list
            .as_array()
            .unwrap()
            .iter()
            .find(|info| info["portUid"] == uid)
            .unwrap();
        assert_eq!(controller["profileId"], id);
        assert_eq!(controller["pickup"], true);
        let commands = monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {
            panic!("a simulated message reached a physical input listener");
        });
        assert_eq!(commands.len(), 1, "{port}");
        session.apply(session.stamp(), &commands).unwrap();
        let actual = session
            .document()
            .manifest()
            .pointer(key)
            .and_then(Value::as_f64)
            .unwrap();
        assert!(
            (actual - f64::from(expected) / 127.0 * 1.5).abs() < 1e-9,
            "{port}: {actual}"
        );

        let sent = ControllerAction::Sent { port: port.into() };
        if id == "novation.launchkey-mk3" {
            assert_eq!(
                monitor.mcp(&sent, &session, None).unwrap(),
                "9F 0C 7F BF 09 02"
            );
            monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {});
            assert_eq!(monitor.mcp(&sent, &session, None).unwrap(), "");
            let set_enabled = |enabled| ControllerAction::SetController {
                uid: uid.clone(),
                profile: None,
                enabled: Some(enabled),
                pickup: None,
            };
            let status = monitor.mcp(&set_enabled(false), &session, None).unwrap();
            assert_eq!(status["stage"], "Matched");
            assert_eq!(status["enabled"], false);
            assert!(monitor.mcp(&inject, &session, None).is_err());
            monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {});
            assert_eq!(monitor.mcp(&sent, &session, None).unwrap(), "9F 0C 00");
            monitor.mcp(&set_enabled(true), &session, None).unwrap();
            monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {});
            assert_eq!(
                monitor.mcp(&sent, &session, None).unwrap(),
                "9F 0C 7F BF 09 02"
            );
        } else {
            assert_eq!(monitor.mcp(&sent, &session, None).unwrap(), "");
        }
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_bundled_transport_and_jog_respect_edges_and_simulator_scope() {
    use crate::{Desktop, Workspace};
    use ndms_mcp::ControllerAction;
    use profiles::{ProfileAction, Runtime};
    use serde_json::json;

    let catalog = profiles::Catalog::default();
    let mut runtime = Runtime::default();
    let port = "KL Essential 61 mk3 MIDI";
    assert!(runtime.rematch(&catalog, port));
    let intent = |runtime: &Runtime, cc, value, held| {
        let word = u32::from_be_bytes([0x20, 0xb0, cc, value]);
        let event = ndms_io::MidiEvent::new(0, &[word]).unwrap();
        runtime.action(mapping::Signal::decode(event).unwrap(), held)
    };
    assert_eq!(intent(&runtime, 20, 127, false), Some(ProfileAction::Stop));
    assert_eq!(intent(&runtime, 21, 127, false), Some(ProfileAction::Play));
    assert_eq!(intent(&runtime, 21, 127, true), None);
    assert_eq!(intent(&runtime, 21, 0, true), None);
    assert_eq!(
        intent(&runtime, 22, 127, false),
        Some(ProfileAction::Record)
    );
    assert_eq!(intent(&runtime, 42, 127, false), Some(ProfileAction::Undo));
    assert_eq!(
        intent(&runtime, 116, 62, false),
        Some(ProfileAction::Jog(-2))
    );
    assert_eq!(intent(&runtime, 116, 64, false), None);
    assert_eq!(
        intent(&runtime, 117, 127, false),
        Some(ProfileAction::ToggleSlot)
    );
    assert_eq!(intent(&runtime, 117, 127, true), None);
    assert_eq!(intent(&runtime, 117, 0, true), None);
    assert!(runtime.rematch(&catalog, "MiniLab 3 MIDI"));
    assert_eq!(
        intent(&runtime, 29, 62, false),
        Some(ProfileAction::Track(-1))
    );
    assert_eq!(
        intent(&runtime, 29, 65, false),
        Some(ProfileAction::Track(1))
    );

    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.workspace = Some(Workspace::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "sceneCount": 1,
                "tracks": [{"type": 0, "name": "One"}, {"type": 0, "name": "Two"}]
            }))
            .unwrap(),
        &ctx,
        false,
    ));
    app.dispatch_profile_action(&ctx, ProfileAction::Track(1));
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(1));
    app.dispatch_profile_action(&ctx, ProfileAction::Track(-1));
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(0));

    let session = &workspace.session;
    let mut monitor = Monitor::default();
    monitor
        .mcp(
            &ControllerAction::Inject {
                port: port.into(),
                packets: vec![[0xb0, 21, 127], [0xb0, 22, 127], [0xb0, 44, 127]],
            },
            session,
            None,
        )
        .unwrap();
    let simulator = monitor.simulated.get_mut(port).unwrap();
    simulator.profile_actions_enabled = true;
    let commands = monitor.poll(&ctx, Some(session), None, true, |_, _, _, _| {});
    assert!(commands.is_empty());
    assert!(monitor.take_profile_action().is_none());
    assert!(monitor.simulated[port].profile_action.is_none());
    assert!(!app.playback.playing);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
fn keylab_for_test(manifest: serde_json::Value) -> (crate::Desktop, Context) {
    use crate::{Desktop, Workspace};
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.workspace = Some(Workspace::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(manifest)
            .unwrap(),
        &ctx,
        false,
    ));
    let monitor = &mut app.midi_monitor;
    monitor.controller.preferences.source = Some(mapping::Port {
        id: 10,
        name: "KL Essential 61 mk3 MIDI".into(),
    });
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.controller.profile.pickup_choice = Some(false);
    (app, ctx)
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
fn poll_keylab_for_test(app: &mut crate::Desktop, ctx: &Context, packets: &[[u8; 3]]) {
    let session = &app.workspace.as_ref().unwrap().session;
    let monitor = &mut app.midi_monitor;
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.controller.queue_physical_for_test(session, packets);
    app.poll_midi_controller(ctx);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_undo_then_fader_in_one_poll() {
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": [{"type": 0, "volume": 0.0}]
    }));
    let workspace = app.workspace.as_mut().unwrap();
    let session = &mut workspace.session;
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetVolume {
                track: session.track_id(0).unwrap(),
                value: 0.25,
            }],
        )
        .unwrap();
    workspace.refresh();

    app.midi_monitor
        .controller
        .queue_physical_for_test(&workspace.session, &[[0xb0, 42, 127], [0xb0, 105, 127]]);
    app.poll_midi_controller(&ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.0);
    assert!(!session.can_undo());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_steps_across_arrangement_group_and_follows_bank() {
    let mut tracks = vec![serde_json::json!({"type": 0, "volume": 0.0}); 9];
    tracks[0]["groupId"] = serde_json::json!(8);
    tracks[8]["type"] = serde_json::json!(3);
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": tracks
    }));
    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let group = session.track_id(8).unwrap();
    let child = session.track_id(0).unwrap();
    workspace.arrangement.select(session.track_id(7).unwrap());
    app.midi_monitor.controller.queue_physical_for_test(
        session,
        &[
            [0xb0, 45, 127],
            [0xb0, 112, 127],
            [0xb0, 45, 0],
            [0xb0, 45, 127],
        ],
    );
    app.poll_midi_controller(&ctx);

    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), Some(child));
    let tracks = &workspace.session.document().manifest()["tracks"];
    assert_eq!(
        tracks[workspace.session.track_index(group).unwrap()]["volume"],
        1.5
    );
    assert_eq!(tracks[7]["volume"], 0.0);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_keeps_the_packet_limit_across_profile_actions() {
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": [{"type": 0, "volume": 0.0}, {"type": 0}]
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let second = session.track_id(1);
    let mut packets = vec![[0xb0, 1, 0]; Monitor::PACKET_LIMIT - 1];
    packets.extend([[0xb0, 45, 127], [0xb0, 105, 127]]);
    app.midi_monitor
        .controller
        .queue_physical_for_test(session, &packets);

    app.poll_midi_controller(&ctx);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), second);
    assert_eq!(
        workspace.session.document().manifest()["tracks"][0]["volume"],
        0.0
    );

    app.poll_midi_controller(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.5);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_record_blocks_the_following_fader_during_session_capture() {
    use crate::record::{RecordingAction, RecordingState};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "sceneCount": 2, "tracks": [{"type": 0, "volume": 0.0}]
    }));
    let recovery = tempfile::tempdir().unwrap();
    app.recording = RecordingState::with_recovery_root(Some(recovery.path()));
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.stamp();
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    app.recording_action(RecordingAction::ShowSession, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    app.midi_monitor.controller.queue_physical_for_test(
        session,
        &[[0xb0, 22, 127], [0xb0, 105, 127], [0xb0, 20, 127]],
    );
    app.poll_midi_controller(&ctx);

    assert!(app.recording.busy());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.0);

    assert!(
        !app.playback.playing,
        "allowed: {}, capture: {}, notice: {:?}",
        app.controller_launch_available(),
        app.recording.session_capture(),
        app.notice.as_ref().map(|notice| &notice.message)
    );
    app.recording_tick(&ctx);
    assert!(!app.recording.session_capture());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_skips_folded_session_tracks_and_keeps_the_scene() {
    use crate::{Desktop, View, arrangement::add_track::TrackMenu, studio};
    use eframe::egui::{self, accesskit};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "sceneCount": 2,
        "tracks": [
            {"type": 3, "name": "Group"},
            {"type": 0, "name": "Hidden", "groupId": 0},
            {"type": 0, "name": "Outside"},
            {"type": 2, "name": "Return", "returnIndex": 0}
        ]
    }));
    app.view = View::Session;
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let draw = |app: &mut Desktop, events| {
        let session = &app.workspace.as_ref().unwrap().session;
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.studio.show_session_with_layout(
                        ui,
                        session,
                        &studio::StudioRuntime {
                            launch: Ok(studio::StudioLaunch::default()),
                            session_recording: false,
                            connectable: false,
                        },
                        TrackMenu {
                            language: crate::settings::Language::English,
                            recent: &[],
                        },
                        studio::SessionLayout::default(),
                        &crate::mixer::CueOutput::Active("Synthetic cue".into()),
                    );
                });
            },
        )
    };
    let collapse = draw(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("Collapse Group"))
        .unwrap()
        .0;
    draw(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: collapse,
                data: None,
            },
        )],
    );

    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let group = session.track_id(0).unwrap();
    let outside = session.track_id(2).unwrap();
    workspace.arrangement.select(group);
    app.studio.select_slot(session.stamp(), group, 1);
    app.midi_monitor
        .controller
        .queue_physical_for_test(session, &[[0xb0, 45, 127], [0xb0, 45, 0], [0xb0, 45, 127]]);
    app.poll_midi_controller(&ctx);

    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), Some(outside));
    assert_eq!(
        app.studio.session_selection(&workspace.session),
        Some(studio::SessionSelection::Slot {
            track: outside,
            scene: 1
        })
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_jog_and_track_keep_session_clip_and_scene_row_selection() {
    use crate::{View, studio::SessionSelection};
    use serde_json::json;

    let (mut app, ctx) = keylab_for_test(json!({
        "formatVersion": 39, "sceneCount": 3, "tracks": [
            {"type": 1, "volume": 0.0, "sessionSlots": [
                {"scene": 1, "lengthBeats": 4.0, "notes": []}
            ]},
            {"type": 1, "volume": 0.0, "sessionSlots": [
                {"scene": 1, "lengthBeats": 4.0, "notes": []}
            ]}
        ]
    }));
    app.view = View::Session;
    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let first = session.track_id(0).unwrap();
    let second = session.track_id(1).unwrap();
    workspace.arrangement.select(first);
    app.studio.set_session_selection(
        session,
        SessionSelection::Slot {
            track: first,
            scene: 0,
        },
    );
    app.midi_monitor.controller.queue_physical_for_test(
        session,
        &[
            [0xb0, 116, 65],
            [0xb0, 105, 127],
            [0xb0, 45, 127],
            [0xb0, 106, 127],
        ],
    );
    app.poll_midi_controller(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    app.studio.follow_clip_revision(session);
    assert_eq!(app.studio.selected_clip_slot(session), Some((second, 1)));
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.5);
    assert_eq!(session.document().manifest()["tracks"][1]["volume"], 1.5);

    app.studio
        .set_session_selection(session, SessionSelection::Scene(1));
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 116, 65]]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.studio.session_selection(session),
        Some(SessionSelection::Scene(2))
    );

    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 45, 0], [0xb0, 45, 127]]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.studio.session_selection(session),
        Some(SessionSelection::Slot {
            track: first,
            scene: 2
        })
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_encoder_push_launches_and_stops_selected_clip() {
    use crate::{Desktop, View};
    use std::time::{Duration, Instant};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "sceneCount": 2, "session": {"launchQuant": 0.0},
        "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
            {"scene": 1, "lengthBeats": 4.0, "launchMode": 1, "notes": []}
        ]}]
    }));
    app.view = View::Session;
    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let track = session.track_id(0).unwrap();
    workspace.arrangement.select(track);
    app.playback.connect_recording_test_clock(session);
    let wait_for_slot = |app: &mut Desktop, active: bool| {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                64.0,
                Default::default(),
                |_| {},
            );
            if let Ok(launch) = app
                .playback
                .studio_runtime(&workspace.session, false)
                .launch
                && let Some(slots) = launch.slots
                && slots.pending.is_empty()
                && slots.active.contains(&(track, 1)) == active
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "selected slot active state did not become {active}: {:?}",
                app.notice.as_ref().map(|notice| &notice.message),
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    poll_keylab_for_test(
        &mut app,
        &ctx,
        &[
            [0xb0, 116, 65],
            [0xb0, 117, 127],
            [0xb0, 117, 127],
            [0xb0, 117, 0],
        ],
    );
    wait_for_slot(&mut app, true);
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 117, 127]]);
    wait_for_slot(&mut app, false);
    assert!(app.playback.playing);
}
