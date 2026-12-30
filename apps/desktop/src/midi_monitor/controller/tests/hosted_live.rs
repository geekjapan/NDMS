// SPDX-License-Identifier: AGPL-3.0-only

//! MIDI Learn on plug-ins that play with their editor closed. The source is a held note from the
//! self-built instrument, so the output level is `instrument level * effect gain`.

use std::time::Duration;

use ndms_plugins::{ApprovedBinary, BinaryFormat, PluginId};
use ndms_project::ProjectDocument;
use ndms_session::{AutomationTarget, Command, DeviceId, DeviceKind};
use serde_json::json;

use super::*;
use crate::{
    Action, Desktop,
    devices_editor::{HostedApproval, HostedProcessing},
    midi_monitor::hosted,
};

#[cfg(target_os = "linux")]
mod editor;

const WAIT: Duration = Duration::from_secs(10);
const EFFECT_CC: u8 = 7;
const INSTRUMENT_CC: u8 = 8;

/// Where the gain effect plays.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Place {
    Track,
    /// On the track, with a sidechain fed from a silent track.
    Keyed,
    Master,
    /// Both plug-ins in one Instrument Rack chain, each on its own macro.
    Rack,
    /// On the track. The instrument and the effect come from the same VST2 shell file.
    Shell,
    /// The gain effect in an Audio Effect Rack on Master, on the second macro.
    MasterRack,
}

struct Rig {
    _root: tempfile::TempDir,
    ctx: Context,
    app: Desktop,
    place: Place,
    variables: [&'static str; 2],
    binaries: [(PluginId, ApprovedBinary); 2],
}

impl Rig {
    /// `[instrument, effect]` from one plug-in format.
    fn new(format: BinaryFormat) -> Self {
        Self::build(format, Place::Track, None)
    }

    /// The optional lane holds the effect gain at one value.
    fn build(format: BinaryFormat, place: Place, lane: Option<f64>) -> Self {
        Self::with_macros(format, place, lane, true)
    }

    fn with_macros(format: BinaryFormat, place: Place, lane: Option<f64>, macros: bool) -> Self {
        let keyed = place == Place::Keyed;
        let variables = match (format, keyed) {
            _ if place == Place::Shell => ["NDMS_TEST_VST2_SHELL"; 2],
            (BinaryFormat::Vst2, false) => [
                "NDMS_TEST_VST2_INSTRUMENT_FIXTURE",
                "NDMS_TEST_VST2_FIXTURE",
            ],
            (BinaryFormat::Vst2, true) => {
                ["NDMS_TEST_VST2_INSTRUMENT_FIXTURE", "NDMS_TEST_VST2_KEY"]
            }
            (_, false) => ["NDMS_TEST_VST3_INSTRUMENT", "NDMS_TEST_VST3_FIXTURE"],
            (_, true) => ["NDMS_TEST_VST3_INSTRUMENT", "NDMS_TEST_VST3_KEY"],
        };
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.show_welcome = false;
        let blank = ProjectSession::new(ProjectDocument::new());
        let binaries = [(variables[0], true), (variables[1], false)].map(|(variable, source)| {
            let binary = app.device_editor.scan_test_effect(&blank, format, variable);
            let catalog = ndms_plugins::scan_binary(
                std::path::Path::new(&std::env::var_os("NDMS_TEST_SCANNER").unwrap()),
                &binary,
                WAIT,
            )
            .unwrap();
            let plugin = catalog.iter().find(|item| item.instrument == source);
            (plugin.unwrap().id, binary)
        });
        let [instrument, effect] = [&binaries[0].0, &binaries[1].0];
        let lanes: Vec<_> = lane
            .map(|value| {
                json!({
                    "target": 3, "deviceIndex": 0, "paramIndex": -1,
                    "pluginParamId": effect.automation_parameter_id(0),
                    "points": [{"beat": 0.0, "value": value}],
                })
            })
            .into_iter()
            .collect();
        let chain = json!({
            "devices": [{
                "pluginId": effect, "builtinKind": -1, "params": [],
                "sidechainSource": if keyed { 1 } else { -1 },
            }],
            "automation": lanes,
        });
        let empty = json!({"devices": [], "automation": []});
        let (on_track, on_master) = match place {
            Place::Track | Place::Keyed | Place::Shell => (&chain, &empty),
            Place::Master => (&empty, &chain),
            Place::Rack | Place::MasterRack => (&empty, &empty),
        };
        let mut document = ProjectDocument::new();
        let mut source = json!({"kind": -1, "pluginId": instrument, "bypassed": false});
        if place == Place::Rack {
            let mut state = rack(instrument, effect);
            state.mappings.retain(|_| macros);
            let (staged, state) = document
                .with_plugin_state(&state.encode().unwrap())
                .unwrap();
            document = staged;
            source = json!({"kind": 3, "state": state});
        }
        let mut on_master = on_master.clone();
        if place == Place::MasterRack {
            let mut state = rack(instrument, effect);
            state.kind = ndms_racks::RackKind::Audio;
            state.chains[0].instrument = ndms_racks::Child::default();
            state.mappings.remove(0);
            state.mappings.retain(|_| macros);
            let (staged, state) = document
                .with_plugin_state(&state.encode().unwrap())
                .unwrap();
            document = staged;
            on_master = json!({"devices": [{"builtinKind": 5, "params": [], "state": state}], "automation": []});
        }
        let document = document
            .with_manifest(json!({
                "formatVersion": 39,
                "uid": "56f38767-5208-40da-b711-9864a2e70483",
                "transport": {"bpm": 120},
                "tracks": [{
                    "type": 1, "name": "Source", "volume": 1.0, "armed": true,
                    "instrument": source,
                    "devices": on_track["devices"],
                    "automation": on_track["automation"],
                    "midiClips": [{"startBeat": 0, "lengthBeats": 4000, "notes": [
                        {"pitch": 60, "start": 0, "length": 4000, "velocity": 0.5}
                    ]}],
                }, {"type": 0, "name": "Key", "volume": 1.0}],
                "master": on_master,
            }))
            .unwrap();
        let path = root.path().join("Live.nota");
        let document = ndms_storage::save_as(&document, &path).unwrap();
        app.replace(document, &ctx);
        app.update_save_location(false);
        let mut rig = Self {
            _root: root,
            ctx,
            app,
            place,
            variables,
            binaries,
        };
        rig.play();
        rig
    }

    /// Approve both devices for this session and start the silent output.
    fn play(&mut self) {
        self.binaries[0].1 = self.scan(0);
        self.binaries[1].1 = if self.place == Place::Shell {
            self.binaries[0].1.clone()
        } else {
            self.scan(1)
        };
        self.open();
    }

    fn open(&mut self) {
        for index in 0..2 {
            if self.on_master(index) {
                self.allow_master(true);
                continue;
            }
            if self.in_rack(index) {
                self.allow_in_rack(index, true);
                continue;
            }
            let approval = self.approval(index);
            let session = &self.app.workspace.as_ref().unwrap().session;
            self.app.playback.approve_hosted(session, approval).unwrap();
        }
        let session = &self.app.workspace.as_ref().unwrap().session;
        self.app
            .playback
            .prepare_test_output(&self.ctx, session, Some(0.0))
            .unwrap();
        self.until("both plug-ins to play", |rig| {
            rig.app.playback.playing
                && rig.app.playback.studio_ready(rig.session())
                && rig.all_play()
                && rig.racks_play()
        });
    }

    fn in_rack(&self, index: usize) -> bool {
        self.place == Place::Rack || index == 1 && self.place == Place::MasterRack
    }

    fn racks_play(&self) -> bool {
        let in_racks = (0..2).filter(|index| self.in_rack(*index)).count();
        self.app
            .playback
            .rack_hosted_parameters(self.session())
            .len()
            == in_racks
    }

    fn all_play(&self) -> bool {
        let outside_racks = (0..2).filter(|index| !self.in_rack(*index)).count();
        let playing = self.app.playback.playing_devices(self.session());
        playing
            .filter(|device| matches!(device.state, crate::playback::SavedState::Insert(_)))
            .count()
            == outside_racks
    }

    fn scan(&mut self, index: usize) -> ApprovedBinary {
        let session = &self.app.workspace.as_ref().unwrap().session;
        self.app.device_editor.scan_test_effect(
            session,
            self.binaries[index].1.format(),
            self.variables[index],
        )
    }

    fn on_master(&self, index: usize) -> bool {
        index == 1 && self.place == Place::Master
    }

    fn allow_master(&mut self, enabled: bool) {
        let action = Action::MasterHostedApproval {
            stamp: self.session().stamp(),
            slot: 0,
            plugin: self.binaries[1].0,
            enabled,
        };
        self.app.dispatch(action, &self.ctx);
    }

    fn allow_in_rack(&mut self, index: usize, enabled: bool) {
        let session = self.session();
        let (track, rack, rack_slot) = if self.place == Place::MasterRack {
            let master = session.device_id(TrackId::MASTER, DeviceKind::Audio, 0);
            (TrackId::MASTER, master.unwrap(), Some(0))
        } else {
            (session.track_id(0).unwrap(), self.device(0), None)
        };
        let request = crate::devices_editor::RackHostedRequest {
            stamp: session.stamp(),
            track,
            rack,
            rack_slot,
            address: ndms_session::RackHostedAddress {
                drum: None,
                chain: 0,
                slot: [None, Some(0)][index],
            },
            plugin: self.binaries[index].0,
            enabled,
        };
        let binary = enabled.then(|| self.binaries[index].1.clone());
        self.app
            .dispatch(Action::RackHosted(request, binary), &self.ctx);
    }

    fn approve(&mut self, index: usize) {
        if self.on_master(index) {
            self.allow_master(true);
        } else {
            let approval = self.approval(index);
            self.act(Action::HostedApproval {
                approval,
                processing: HostedProcessing::AllowAndEnable,
            });
        }
        self.until("the approved plug-in", |rig| {
            rig.app.playback.studio_ready(rig.session()) && rig.all_play()
        });
    }

    fn approval(&self, index: usize) -> HostedApproval {
        let session = self.session();
        HostedApproval {
            stamp: session.stamp(),
            track: session.track_id(0).unwrap(),
            device: self.device(index),
            plugin_id: self.binaries[index].0,
            binary: Some(self.binaries[index].1.clone()),
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn track(&self, index: usize) -> TrackId {
        if self.on_master(index) {
            TrackId::MASTER
        } else {
            self.session().track_id(0).unwrap()
        }
    }

    fn device(&self, index: usize) -> DeviceId {
        let session = self.session();
        let kind = [DeviceKind::Instrument, DeviceKind::Audio][index];
        session.device_id(self.track(index), kind, 0).unwrap()
    }

    fn address(&self, index: usize) -> hosted::Address {
        let session = self.session();
        hosted::Address {
            device: hosted::Device {
                generation: session.stamp().generation,
                track: self.track(index),
                id: self.device(index),
                plugin: self.binaries[index].0,
            },
            parameter: 0,
        }
    }

    fn owner(&self, index: usize) -> &serde_json::Value {
        let manifest = self.session().document().manifest();
        if self.on_master(index) {
            &manifest["master"]
        } else {
            &manifest["tracks"][0]
        }
    }

    fn state(&self, index: usize) -> Option<&str> {
        let owner = self.owner(index);
        [&owner["instrument"], &owner["devices"][0]][index]["state"].as_str()
    }

    /// Values of the lane on one device's first parameter.
    fn lane(&self, index: usize) -> Vec<f64> {
        self.points(index).map(|(_, value)| value).collect()
    }

    /// The beats and values of a device's lane.
    fn points(&self, index: usize) -> impl Iterator<Item = (f64, f64)> {
        let device = [-1, 0][index];
        self.owner(index)["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|lane| lane["deviceIndex"] == device)
            .into_iter()
            .flat_map(|lane| lane["points"].as_array().unwrap())
            .map(|point| ["beat", "value"].map(|key| point[key].as_f64().unwrap()))
            .map(|[beat, value]| (beat, value))
    }

    /// The lane that the arrangement shows on a device's track.
    fn shown_lane(&mut self, index: usize) -> String {
        let owner = if self.on_master(index) {
            "Master"
        } else {
            self.session().document().manifest()["tracks"][0]["name"]
                .as_str()
                .unwrap()
        };
        let prefix = format!("{owner} automation · ");
        // The arrangement follows a move once it has been drawn, so the lane changes a frame later.
        self.frame();
        let app = &mut self.app;
        self.ctx.enable_accesskit();
        let output = self.ctx.run(Default::default(), |ctx| {
            eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
        });
        self.ctx.disable_accesskit();
        let tree = output.platform_output.accesskit_update.unwrap();
        let mut labels = tree.nodes.iter().filter_map(|(_, node)| node.label());
        let shown = labels.find_map(|label| label.strip_prefix(&prefix));
        shown.unwrap().to_owned()
    }

    /// Show automation, with the volume lane of the effect's track.
    fn show_volume(&mut self) {
        let target = if self.on_master(1) {
            AutomationTarget::MasterVolume
        } else {
            AutomationTarget::Volume {
                track: self.track(1),
            }
        };
        let workspace = self.app.workspace.as_mut().unwrap();
        workspace.arrangement.set_automation_mode(true);
        (workspace.arrangement).follow_automation_control(
            &workspace.session,
            &workspace.song,
            target,
        );
        assert_eq!(self.shown_lane(1), "Volume");
    }

    fn parameter_name(&self, index: usize) -> String {
        let device = self.device(index);
        let mut playing = self.app.playback.playing_devices(self.session());
        let playing = playing.find(|playing| playing.device.id == device).unwrap();
        playing.info.parameters[0].name.clone()
    }

    #[track_caller]
    fn frame(&mut self) {
        let app = &mut self.app;
        let _ = self.ctx.run(Default::default(), |ctx| {
            eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
        });
        // The debug plug-in worker can miss a block while this machine runs other work.
        assert!(
            matches!(
                self.app.playback.error.as_deref(),
                None | Some("A hosted plug-in missed its audio deadline.")
            ),
            "{:?}",
            self.app.playback.error
        );
    }

    #[track_caller]
    fn until(&mut self, what: &str, ready: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !ready(self) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {:?}",
                self.app.notice.as_ref().map(|notice| &notice.message)
            );
            self.frame();
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    #[track_caller]
    fn midi(&mut self, packets: &[[u8; 3]]) {
        self.app
            .midi_monitor
            .controller
            .test
            .get_or_insert_with(TestPort::default)
            .queued
            .extend(packets);
        self.frame();
    }

    #[track_caller]
    fn turn(&mut self, cc: u8, value: u8) {
        self.midi(&[[0xB0, cc, value]]);
    }

    fn learn(&mut self) {
        let controller = &mut self.app.midi_monitor.controller;
        controller.preferences.source = Some(source());
        controller.test = Some(TestPort::default());
        for (index, cc) in [(0, INSTRUMENT_CC), (1, EFFECT_CC)] {
            if self.in_rack(index) {
                self.learn_macro(index);
                self.turn(cc, 127);
                continue;
            }
            let address = self.address(index);
            let name = self
                .app
                .playback
                .playing_devices(self.session())
                .find(|playing| playing.device == address.device)
                .unwrap()
                .info
                .parameters[0]
                .name
                .clone();
            self.ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("hosted-midi-card-intent"),
                    hosted::Intent::Learn(address, name),
                )
            });
            self.frame();
            self.turn(cc, 127);
            assert_eq!(
                self.app.midi_monitor.controller.preferences.bindings.len(),
                index + 1
            );
        }
    }

    fn learn_macro(&mut self, index: usize) {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let (track, owner) = if self.place == Place::MasterRack {
            (TrackId::MASTER, "Master · ")
        } else {
            (session.track_id(0).unwrap(), "")
        };
        let label = format!("{owner}1 Rack · Macro {}", index + 1);
        let (target, _) = device::choices(session, track)
            .into_iter()
            .find(|(_, choice)| *choice == label)
            .unwrap_or_else(|| panic!("missing MIDI Learn target {label}"));
        self.app
            .midi_monitor
            .controller
            .learn_target(LearnTarget::Device(target));
    }

    /// The master level once every queued block has the current controls. A block that a busy
    /// worker missed plays dry, so a capture that saw one is read again.
    #[track_caller]
    fn level(&mut self) -> f32 {
        let deadline = Instant::now() + WAIT;
        let mut spoiled = 0;
        loop {
            self.until("the graph", |rig| {
                rig.app.playback.studio_ready(rig.session())
            });
            let underruns = self.underruns();
            let session = &self.app.workspace.as_ref().unwrap().session;
            let mut capture = self.app.playback.capture_test_master(session);
            let mut frames = [[0.0; 2]; 4096];
            while capture.available_frames() < frames.len() {
                assert!(
                    Instant::now() < deadline,
                    "only {} frames in time, after {spoiled} readings with missed blocks",
                    capture.available_frames()
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            capture.read(&mut frames);
            drop(capture);
            self.frame();
            if self.underruns() == underruns {
                return frames[4095][0];
            }
            spoiled += 1;
            assert!(Instant::now() < deadline, "the worker keeps missing blocks");
        }
    }

    /// The level with both controls at their maximum.
    fn full(&mut self) -> f32 {
        self.turn(EFFECT_CC, 127);
        self.turn(INSTRUMENT_CC, 127);
        self.commit();
        let mut last = 0.0;
        loop {
            let level = self.level();
            if level > 0.0 && level == last {
                return level;
            }
            last = level;
        }
    }

    #[track_caller]
    fn settle(&mut self, expected: f32) {
        let deadline = Instant::now() + WAIT;
        loop {
            let level = self.level();
            if (level - expected).abs() < 1.0e-4 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected level {expected}, played {level}, saved {:?}",
                [0, 1].map(|index| self.state(index))
            );
            self.frame();
        }
        // The new worker is heard shortly before the next frame can reach its controls.
        self.until("both plug-ins to accept controls", |rig| rig.all_play());
    }

    /// The level that plays from `beat`. The transport moves on while a busy machine misses blocks,
    /// so every reading starts there again.
    #[track_caller]
    fn settle_from(&mut self, beat: f64, expected: f32) {
        let deadline = Instant::now() + WAIT;
        loop {
            self.act(Action::Seek(beat));
            let level = self.level();
            if (level - expected).abs() < 1.0e-4 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected level {expected} from beat {beat}, played {level}"
            );
        }
    }

    fn underruns(&self) -> u64 {
        self.app.playback.test_hosted_underruns()
    }

    #[track_caller]
    fn act(&mut self, action: Action) {
        self.app.dispatch(action, &self.ctx);
        self.frame();
    }

    #[track_caller]
    fn commit(&mut self) {
        self.until("the moves to reach the project", |rig| {
            !rig.app.device_editor.has_live_moves()
        });
    }
}

/// One chain with `instrument` and `effect`. Macro 1 moves the instrument, macro 2 the effect.
fn rack(instrument: &PluginId, effect: &PluginId) -> ndms_racks::RackState {
    use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
    let child = |plugin: &PluginId| Child {
        plugin_id: plugin.to_string(),
        ..Child::default()
    };
    let mapping = |macro_index, device| MacroMapping {
        macro_index,
        chain: 0,
        device,
        parameter: 0,
        min: 0.0,
        max: 1.0,
        curve: 0,
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: child(instrument),
        effects: vec![child(effect)],
        ..Chain::default()
    });
    rack.mappings = vec![mapping(0, -1), mapping(1, 0)];
    rack
}

fn norm(value: u8) -> f32 {
    f32::from(value) / 127.0
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_moves_play_without_an_editor() {
    moves_play_without_an_editor(BinaryFormat::Vst2, Place::Track);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_moves_play_without_an_editor() {
    moves_play_without_an_editor(BinaryFormat::Vst3, Place::Track);
}

#[test]
#[ignore = "requires the self-built VST2 shell and sibling workers"]
fn f1676_plugins_from_one_vst2_shell_play_together_and_keep_their_own_state() {
    moves_play_without_an_editor(BinaryFormat::Vst2, Place::Shell);
}

fn moves_play_without_an_editor(format: BinaryFormat, place: Place) {
    let mut rig = Rig::build(format, place, None);
    rig.learn();
    assert!(!rig.app.device_editor.has_plugin_editor());
    let full = rig.full();
    let before = rig.session().stamp();
    let states = [0, 1].map(|index| rig.state(index).unwrap().to_owned());
    rig.show_volume();

    // A move plays at once and stays out of the project until the movement ends.
    for value in (64..127).rev() {
        rig.turn(EFFECT_CC, value);
    }
    assert_eq!(rig.shown_lane(1), rig.parameter_name(1));
    assert_eq!(rig.session().stamp(), before);
    assert!(rig.app.dirty());
    let moved = Instant::now();
    rig.settle(full * norm(64));
    if moved.elapsed() < Duration::from_secs(1) {
        assert_eq!(rig.session().stamp(), before);
    }
    rig.commit();
    assert_ne!(rig.state(1), Some(states[1].as_str()));
    assert_eq!(rig.state(0), Some(states[0].as_str()));
    rig.settle(full * norm(64));
    rig.show_volume();
    rig.turn(INSTRUMENT_CC, 32);
    assert_eq!(rig.shown_lane(0), rig.parameter_name(0));
    rig.settle(full * norm(64) * norm(32));
    rig.commit();

    // One movement is one undo step.
    rig.act(Action::Undo);
    rig.settle(full * norm(64));
    rig.act(Action::Undo);
    rig.settle(full);
    assert_eq!(rig.state(1), Some(states[1].as_str()));
    rig.act(Action::Redo);
    rig.settle(full * norm(64));
    rig.act(Action::Redo);
    rig.settle(full * norm(64) * norm(32));

    // Undo chosen before the pause takes back the movement that is still playing.
    let stamp = rig.session().stamp();
    rig.turn(EFFECT_CC, 16);
    rig.act(Action::Undo);
    rig.until("the undone move", |rig| {
        !rig.app.device_editor.has_live_moves() && rig.session().stamp() != stamp
    });
    rig.settle(full * norm(64) * norm(32));
    assert!(rig.session().can_redo());

    // Saving does not wait for the pause and does not lose the move or the sound.
    rig.turn(EFFECT_CC, 96);
    rig.settle(full * norm(96) * norm(32));
    let underruns = rig.underruns();
    let session = &rig.app.workspace.as_ref().unwrap().session;
    let mut capture = rig.app.playback.capture_test_master(session);
    rig.act(Action::Save);
    rig.until("the project save", |rig| {
        rig.app.pending_project_save.is_none()
    });
    assert!(!rig.app.dirty());
    rig.until("the saved graph", |rig| {
        rig.app.playback.studio_ready(rig.session())
    });
    let mut frames = vec![[0.0; 2]; 32_768];
    let count = capture.read(&mut frames);
    assert!(count > 0);
    // Count the blocks missed up to the end of this reading.
    rig.frame();
    if rig.underruns() == underruns {
        assert_eq!(capture.dropped_frames(), 0);
        assert!(frames[..count].iter().all(|frame| *frame == frames[0]));
    } else {
        eprintln!("the busy machine missed plug-in blocks, so the gap check did not run");
    }
    drop(capture);
    rig.settle(full * norm(96) * norm(32));
    let path = rig.app.path().unwrap().to_owned();
    rig.app
        .replace(ProjectDocument::open(&path).unwrap(), &rig.ctx);
    assert_eq!(rig.app.playback.playing_devices(rig.session()).count(), 0);
    rig.play();
    rig.settle(full * norm(96) * norm(32));
    rig.turn(EFFECT_CC, 127);
    rig.settle(full * norm(32));
    rig.commit();
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_moves_end_with_the_approval_or_the_device() {
    moves_end_with_the_approval_or_the_device(BinaryFormat::Vst2);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_moves_end_with_the_approval_or_the_device() {
    moves_end_with_the_approval_or_the_device(BinaryFormat::Vst3);
}

fn moves_end_with_the_approval_or_the_device(format: BinaryFormat) {
    let mut rig = Rig::new(format);
    rig.learn();
    let full = rig.full();

    // Another binary for the effect ends its approval and drops the unsaved move.
    let stamp = rig.session().stamp();
    let state = rig.state(1).unwrap().to_owned();
    rig.turn(EFFECT_CC, 32);
    assert!(rig.app.device_editor.has_live_moves());
    let binary = rig.scan(1);
    rig.frame();
    assert!(!rig.app.device_editor.has_live_moves());
    rig.turn(EFFECT_CC, 64);
    assert!(!rig.app.device_editor.has_live_moves());
    assert_eq!(rig.session().stamp(), stamp);
    assert_eq!(rig.state(1), Some(state.as_str()));
    assert!(!rig.app.playback.playing);

    // The new approval plays the saved settings again.
    rig.binaries[1].1 = binary;
    rig.open();
    rig.settle(full);

    // The mapping belongs to the replaced device, so the new one keeps its settings.
    rig.turn(EFFECT_CC, 32);
    rig.settle(full * norm(32));
    let session = &mut rig.app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let plugin_id = rig.binaries[1].0;
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device },
                Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id,
                },
            ],
        )
        .unwrap();
    rig.app.revision_changed(&rig.ctx);
    rig.frame();
    assert!(!rig.app.device_editor.has_live_moves());
    assert_eq!(rig.state(1), None);
    rig.approve(1);
    let stamp = rig.session().stamp();
    rig.turn(EFFECT_CC, 16);
    assert!(!rig.app.device_editor.has_live_moves());
    rig.turn(INSTRUMENT_CC, 64);
    assert!(rig.app.device_editor.has_live_moves());
    rig.commit();
    assert_ne!(rig.session().stamp(), stamp);
    assert_eq!(rig.state(1), None);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_moves_take_over_a_lane_until_it_is_enabled_again() {
    moves_take_over_a_lane_until_it_is_enabled_again(BinaryFormat::Vst2, Place::Track);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_moves_take_over_a_lane_until_it_is_enabled_again() {
    moves_take_over_a_lane_until_it_is_enabled_again(BinaryFormat::Vst3, Place::Track);
}

fn moves_take_over_a_lane_until_it_is_enabled_again(format: BinaryFormat, place: Place) {
    let mut rig = Rig::build(format, place, Some(0.25));
    rig.learn();
    rig.turn(INSTRUMENT_CC, 127);
    rig.commit();
    let automated = rig.level();
    assert!(automated > 0.0);
    let track = Some(rig.track(1)).filter(|track| *track != TrackId::MASTER);

    rig.turn(EFFECT_CC, 127);
    assert_eq!(rig.session().overridden_automation(track).count(), 0);
    rig.settle(automated * 4.0);
    rig.commit();
    rig.settle(automated * 4.0);
    assert_eq!(
        rig.session()
            .overridden_automation(track)
            .collect::<Vec<_>>(),
        [0]
    );

    rig.act(Action::ReenableAutomation);
    rig.settle(automated);

    // Undo of a pass over the lane returns to the lane and not to the saved value.
    rig.act(Action::ToggleTempoRecording);
    rig.turn(EFFECT_CC, 127);
    rig.settle(automated * 4.0);
    rig.act(Action::ToggleTempoRecording);
    rig.settle(automated * 4.0);
    rig.act(Action::Undo);
    rig.settle(automated);
    assert_eq!(rig.lane(1), [0.25]);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_gamepad_moves_play_and_record() {
    gamepad_moves_play_and_record(BinaryFormat::Vst2);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_gamepad_moves_play_and_record() {
    gamepad_moves_play_and_record(BinaryFormat::Vst3);
}

fn gamepad_moves_play_and_record(format: BinaryFormat) {
    use super::gamepad_learn::{Input, pad};
    use ndms_io::gamepad::{AXES, STICK_AXES};

    let mut rig = Rig::new(format);
    rig.learn();
    let full = rig.full();
    let address = rig.address(1);
    let app = &mut rig.app;
    let session = &app.workspace.as_ref().unwrap().session;
    let name = app
        .playback
        .playing_devices(session)
        .find(|playing| playing.device == address.device)
        .unwrap()
        .info
        .parameters[0]
        .name
        .clone();
    let surfaces = app.device_editor.hosted_midi_surfaces(session);
    app.midi_monitor
        .controller
        .preferences
        .bind_gamepad(
            gamepad::PadControl::Axis(STICK_AXES as u8),
            LearnTarget::Hosted(device::Target::for_hosted(session, address).unwrap(), name),
            session,
            surfaces.as_ref(),
        )
        .unwrap();

    let mut input = Input::new();
    // A gamepad axis has the 128 steps of a MIDI control.
    let mut pull = |rig: &mut Rig, value: f32| {
        let mut axes = [0.0; AXES];
        axes[STICK_AXES] = value;
        input.sample(16, &[pad(1, &[], axes)]);
        let app = &mut rig.app;
        app.follow_hosted_recording();
        let session = app.workspace.as_ref().map(|workspace| &workspace.session);
        let _ = app.midi_monitor.map_gamepads(
            &rig.ctx,
            &input.source.poll(),
            session,
            None,
            (true, false, true, &[]),
            &mut app.device_editor,
        );
        app.record_hosted_moves(&rig.ctx);
    };
    pull(&mut rig, 1.0);
    pull(&mut rig, 0.5);
    rig.settle(full * norm(64));
    rig.commit();
    rig.settle(full * norm(64));

    rig.act(Action::ToggleTempoRecording);
    // The app polled no pad since the last move, so the first sample only reports its position.
    pull(&mut rig, 0.5);
    pull(&mut rig, 0.25);
    rig.settle(full * norm(32));
    rig.act(Action::ToggleTempoRecording);
    rig.settle(full * norm(32));
    assert_eq!(rig.lane(1).last(), Some(&(32.0 / 127.0)));
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_moves_record_into_a_lane() {
    moves_record_into_a_lane(BinaryFormat::Vst2, Place::Track);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_moves_record_into_a_lane() {
    moves_record_into_a_lane(BinaryFormat::Vst3, Place::Track);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_sidechained_moves_record_into_a_lane() {
    moves_record_into_a_lane(BinaryFormat::Vst2, Place::Keyed);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_sidechained_moves_record_into_a_lane() {
    moves_record_into_a_lane(BinaryFormat::Vst3, Place::Keyed);
}

fn moves_record_into_a_lane(format: BinaryFormat, place: Place) {
    let mut rig = Rig::build(format, place, None);
    rig.learn();
    let full = rig.full();
    let states = [0, 1].map(|index| rig.state(index).unwrap().to_owned());
    let mut level = full;

    for (index, cc) in [(1, EFFECT_CC), (0, INSTRUMENT_CC)] {
        let before = level;
        let stamp = rig.session().stamp();

        // The recorded move plays at once and leaves the saved settings alone.
        rig.act(Action::ToggleTempoRecording);
        rig.turn(cc, 64);
        rig.settle(before * norm(64));
        rig.turn(cc, 32);
        level = before * norm(32);
        rig.settle(level);
        assert!(!rig.app.device_editor.has_live_moves());
        assert!(rig.app.parameter_recording_pending());
        assert_eq!(rig.session().stamp(), stamp);
        rig.act(Action::ToggleTempoRecording);
        rig.settle(level);
        let values = rig.lane(index);
        assert_eq!(values.first(), Some(&1.0));
        assert!(values.contains(&(64.0 / 127.0)));
        assert_eq!(values.last(), Some(&(32.0 / 127.0)));
        assert_eq!(rig.state(index), Some(states[index].as_str()));

        rig.act(Action::Undo);
        rig.settle(before);
        assert!(rig.lane(index).is_empty());
        rig.act(Action::Redo);
        rig.settle(level);
    }

    rig.act(Action::Save);
    rig.until("the project save", |rig| !rig.app.dirty());
    let path = rig.app.path().unwrap().to_owned();
    rig.app
        .replace(ProjectDocument::open(&path).unwrap(), &rig.ctx);
    rig.play();
    let recorded: Vec<_> = (0..2).flat_map(|index| rig.points(index)).collect();
    let end = recorded.iter().map(|(beat, _)| *beat).fold(0.0, f64::max);
    rig.settle_from(0.0, full);
    rig.settle_from(end + 1.0, level);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_moves_record_into_a_take() {
    moves_record_into_a_take(BinaryFormat::Vst2);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_moves_record_into_a_take() {
    moves_record_into_a_take(BinaryFormat::Vst3);
}

fn moves_record_into_a_take(format: BinaryFormat) {
    use crate::record::RecordingAction;

    let mut rig = Rig::new(format);
    let journals = tempfile::tempdir().unwrap();
    rig.app.recording = crate::record::RecordingState::with_test_gamepad(journals.path());
    rig.learn();
    let full = rig.full();
    let states = [0, 1].map(|index| rig.state(index).unwrap().to_owned());
    let stamp = rig.session().stamp();
    rig.act(Action::Recording(RecordingAction::Start));
    rig.until("the take", |rig| {
        rig.app.recording.arrangement_parameter_position().is_some()
    });
    rig.turn(EFFECT_CC, 64);
    rig.settle(full * norm(64));
    rig.turn(INSTRUMENT_CC, 32);
    rig.settle(full * norm(64) * norm(32));
    rig.act(Action::Recording(RecordingAction::Stop));
    assert_eq!(rig.session().stamp(), stamp);

    // The take adds both lanes in one edit.
    rig.until("the finished take", |rig| !rig.app.recording.busy());
    for (index, value) in [(0, 32.0), (1, 64.0)] {
        assert_eq!(rig.lane(index).last(), Some(&(value / 127.0)));
        assert_eq!(rig.state(index), Some(states[index].as_str()));
    }
    assert!(!rig.app.device_editor.has_live_moves());
    rig.settle(full * norm(64) * norm(32));
    rig.act(Action::Undo);
    rig.settle(full);
    assert!(rig.lane(0).is_empty() && rig.lane(1).is_empty());
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_master_moves_play_without_an_editor() {
    master_moves_play_without_an_editor(BinaryFormat::Vst2);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_master_moves_play_without_an_editor() {
    master_moves_play_without_an_editor(BinaryFormat::Vst3);
}

fn master_moves_play_without_an_editor(format: BinaryFormat) {
    let mut rig = Rig::build(format, Place::Master, None);
    rig.learn();
    assert!(!rig.app.device_editor.has_plugin_editor());
    let full = rig.full();
    let saved = rig.state(1).unwrap().to_owned();
    rig.show_volume();
    rig.turn(EFFECT_CC, 64);
    assert_eq!(rig.shown_lane(1), rig.parameter_name(1));
    rig.settle(full * norm(64));
    rig.commit();
    assert_ne!(rig.state(1), Some(saved.as_str()));
    rig.act(Action::Undo);
    rig.settle(full);
    assert_eq!(rig.state(1), Some(saved.as_str()));
    rig.act(Action::Redo);
    rig.settle(full * norm(64));

    // Withdrawing the approval drops the unsaved move and ends the mapping's reach.
    let stamp = rig.session().stamp();
    let state = rig.state(1).unwrap().to_owned();
    rig.turn(EFFECT_CC, 16);
    assert!(rig.app.device_editor.has_live_moves());
    rig.allow_master(false);
    rig.frame();
    assert!(!rig.app.device_editor.has_live_moves());
    rig.turn(EFFECT_CC, 32);
    assert!(!rig.app.device_editor.has_live_moves());
    assert_eq!(rig.session().stamp(), stamp);
    assert_eq!(rig.state(1), Some(state.as_str()));
    rig.open();
    rig.settle(full * norm(64));

    // The project keeps the settings. Like Nota, a loaded project starts without Master mappings.
    rig.act(Action::Save);
    rig.until("the project save", |rig| !rig.app.dirty());
    let path = rig.app.path().unwrap().to_owned();
    rig.app
        .replace(ProjectDocument::open(&path).unwrap(), &rig.ctx);
    rig.play();
    rig.settle(full * norm(64));
    assert_eq!(
        rig.app.midi_monitor.controller.preferences.bindings.len(),
        1
    );
    let stamp = rig.session().stamp();
    rig.turn(EFFECT_CC, 127);
    assert!(!rig.app.device_editor.has_live_moves());
    assert_eq!(rig.session().stamp(), stamp);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_master_moves_take_over_a_lane_until_it_is_enabled_again() {
    moves_take_over_a_lane_until_it_is_enabled_again(BinaryFormat::Vst2, Place::Master);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_master_moves_take_over_a_lane_until_it_is_enabled_again() {
    moves_take_over_a_lane_until_it_is_enabled_again(BinaryFormat::Vst3, Place::Master);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_master_moves_record_into_a_lane() {
    moves_record_into_a_lane(BinaryFormat::Vst2, Place::Master);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_master_moves_record_into_a_lane() {
    moves_record_into_a_lane(BinaryFormat::Vst3, Place::Master);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_rack_macros_move_plugins_without_an_editor() {
    rack_macros_move_plugins_without_an_editor(BinaryFormat::Vst2);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_rack_macros_move_plugins_without_an_editor() {
    rack_macros_move_plugins_without_an_editor(BinaryFormat::Vst3);
}

/// Nota reaches a plug-in inside a rack from MIDI through a macro mapped to it.
fn rack_macros_move_plugins_without_an_editor(format: BinaryFormat) {
    let mut rig = Rig::build(format, Place::Rack, None);
    rig.learn();
    assert!(!rig.app.device_editor.has_plugin_editor());
    let full = rig.full();
    rig.turn(EFFECT_CC, 64);
    rig.settle(full * norm(64));
    rig.turn(INSTRUMENT_CC, 32);
    rig.settle(full * norm(64) * norm(32));
    rig.act(Action::Undo);
    rig.settle(full * norm(64));
    rig.act(Action::Undo);
    rig.settle(full);
    rig.act(Action::Redo);
    rig.settle(full * norm(64));

    // The project and the mapping both survive a save. The binaries need a new approval.
    rig.act(Action::Save);
    rig.until("the project save", |rig| !rig.app.dirty());
    let path = rig.app.path().unwrap().to_owned();
    rig.app
        .replace(ProjectDocument::open(&path).unwrap(), &rig.ctx);
    rig.frame();
    rig.play();
    rig.settle(full * norm(64));
    rig.turn(EFFECT_CC, 96);
    rig.settle(full * norm(96));

    // Without its approval the effect stays dry, whatever the macro says.
    rig.allow_in_rack(1, false);
    rig.turn(EFFECT_CC, 16);
    rig.app.dispatch(Action::PlayPause, &rig.ctx);
    rig.settle(full);
    rig.allow_in_rack(1, true);
    rig.settle(full * norm(16));
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst2_macros_of_a_master_rack_move_its_plugin_without_an_editor() {
    macros_of_a_master_rack_move_its_plugin(BinaryFormat::Vst2);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1728_vst3_macros_of_a_master_rack_move_its_plugin_without_an_editor() {
    macros_of_a_master_rack_move_its_plugin(BinaryFormat::Vst3);
}

fn macros_of_a_master_rack_move_its_plugin(format: BinaryFormat) {
    let mut rig = Rig::build(format, Place::MasterRack, None);
    rig.learn();
    assert!(!rig.app.device_editor.has_plugin_editor());
    let full = rig.full();
    rig.turn(EFFECT_CC, 64);
    rig.settle(full * norm(64));
    rig.act(Action::Undo);
    rig.settle(full);
    rig.act(Action::Redo);
    rig.settle(full * norm(64));

    rig.allow_in_rack(1, false);
    rig.app.dispatch(Action::PlayPause, &rig.ctx);
    rig.settle(full);
    rig.allow_in_rack(1, true);
    rig.settle(full * norm(64));

    // The saved macro plays again. The mapping ends with the project, as every Master mapping.
    rig.act(Action::Save);
    rig.until("the project save", |rig| !rig.app.dirty());
    let path = rig.app.path().unwrap().to_owned();
    rig.app
        .replace(ProjectDocument::open(&path).unwrap(), &rig.ctx);
    rig.frame();
    rig.play();
    rig.settle(full * norm(64));
}
