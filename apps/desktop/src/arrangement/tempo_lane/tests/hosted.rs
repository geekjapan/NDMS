// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::ApprovedHostedAutomation;
use ndms_session::{AutomationPoint, AutomationTarget, HostedEffect, PluginId};

const PLUGIN: PluginId = PluginId::Vst2(0x4e444d53);

struct Panel {
    ui: Harness,
    effects: Vec<ApprovedHostedAutomation>,
    instrument: Option<crate::playback::HostedAutomation>,
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    card: Option<card::Fixture>,
}

impl Panel {
    fn new() -> Self {
        Self::with_manifest(|_| {})
    }

    fn with_manifest(configure: impl FnOnce(&mut Value)) -> Self {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        let effect = json!({"builtinKind":-1,"pluginId":PLUGIN,"bypassed":false});
        manifest["tracks"] = json!([{"name":"Channel","type":1,"devices":[effect.clone()],
            "instrument":{"kind":-1,"pluginId":PLUGIN,"bypassed":true}}]);
        manifest["master"] = json!({"devices":[effect]});
        configure(&mut manifest);
        let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
        ui.app
            .workspace
            .as_mut()
            .unwrap()
            .arrangement
            .set_automation_mode(true);
        let device = ui
            .session()
            .device_id(ui.session().track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        let effects = [HostedEffect::Track(device), HostedEffect::Master(0)]
            .into_iter()
            .map(|target| {
                ApprovedHostedAutomation::new(
                    target,
                    PLUGIN,
                    "Test effect".into(),
                    48000,
                    true,
                    vec![
                        (11, "Gain".into()),
                        (43, "Cutoff".into()),
                        (77, "Cutoff".into()),
                        (95, "Mix".into()),
                    ],
                )
                .unwrap()
            })
            .collect();
        Self {
            ui,
            effects,
            instrument: None,
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            card: None,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.ui.time += 0.01;
        let mut commands = vec![];
        let output = self.ui.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1040., 720.))),
                events,
                time: Some(self.ui.time),
                ..Default::default()
            },
            |ctx| {
                let ws = self.ui.app.workspace.as_mut().unwrap();
                ws.arrangement.lanes.approved = self
                    .effects
                    .iter()
                    .cloned()
                    .map(crate::playback::HostedAutomation::Effect)
                    .chain(self.instrument.clone())
                    .collect();
                #[cfg(any(target_os = "macos", target_os = "linux", windows))]
                if let Some(card) = &self.card {
                    ws.arrangement
                        .lanes
                        .prepare_card(&ws.session, card.surface());
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands = ws
                        .arrangement
                        .show(
                            ui,
                            &ws.session,
                            &ws.song,
                            &ws.assets,
                            (0., false),
                            TrackMenu {
                                language: Default::default(),
                                recent: &[],
                            },
                            &CueOutput::Disabled,
                        )
                        .commands;
                });
            },
        );
        if !commands.is_empty() {
            self.ui.app.dispatch(
                Action::PanelCommands(self.ui.session().stamp(), commands),
                &self.ui.ctx,
            );
        }
        output
    }

    fn click(&mut self, at: Pos2) {
        self.frame(vec![
            Event::PointerMoved(at),
            pointer(at, PointerButton::Primary, true, Modifiers::NONE),
        ]);
        self.frame(vec![pointer(
            at,
            PointerButton::Primary,
            false,
            Modifiers::NONE,
        )]);
    }

    fn find(&mut self, label: &str) -> Pos2 {
        rect(&self.frame(vec![]), label).center()
    }

    fn select(&mut self, label: &str) {
        let at = self.find(label);
        self.click(at);
    }

    fn filter(&mut self, owner: &str, query: &str) -> FullOutput {
        self.filter_device(owner, "Audio FX 1 · Test effect", query)
    }

    fn filter_device(&mut self, owner: &str, title: &str, query: &str) -> FullOutput {
        self.select(&format!("{owner} automation destination"));
        let menu = self.find(title);
        self.frame(vec![Event::PointerMoved(menu)]);
        self.frame(vec![]);
        self.select("Filter parameters");
        self.frame(vec![Event::Text(query.into())]);
        self.frame(vec![])
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod card;

fn visible(frame: &FullOutput, label: &str) -> bool {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
}

#[test]
fn filtering_and_switching_effects_uses_stable_ids_and_undo_restores_each_curve() {
    let mut panel = Panel::new();
    let before = panel.ui.session().document().manifest().clone();
    let matches = panel.filter("Channel", "cUto");
    assert!(visible(&matches, "Cutoff · 43"));
    assert!(!visible(&matches, "Gain · 11"));
    panel.select("Cutoff · 77");
    let at = panel.find("Channel automation · Cutoff");
    assert!(!panel.ui.session().can_undo());
    panel.ui.time += 1.;
    panel.click(at);
    panel.click(at);
    let edited = panel.ui.session().document().manifest().clone();
    let lane = &edited["tracks"][0]["automation"][0];
    assert_eq!(lane["pluginParamId"], "vst2-p77");
    assert_eq!(lane["deviceIndex"], 0);
    assert_eq!(lane["points"][0]["value"], 0.5);
    let empty = panel.filter("Channel", "unmatched");
    assert!(visible(&empty, "No matching parameters."));
    panel.select("Cancel");
    panel.find("Channel automation · Cutoff");
    assert_eq!(panel.ui.session().document().manifest(), &edited);
    panel.filter("Master", "gain");
    panel.select("Gain · 11");
    let at = panel.find("Master automation · Gain");
    panel.ui.time += 1.;
    panel.click(at);
    panel.click(at);
    let master = panel.ui.session().document().manifest().clone();
    assert_eq!(
        master["master"]["automation"][0]["pluginParamId"],
        "vst2-p11"
    );
    assert_eq!(master["tracks"], edited["tracks"]);
    panel.select("Channel automation destination");
    panel.select("Pan");
    panel.find("Channel automation · Pan");
    assert_eq!(panel.ui.session().document().manifest(), &master);
    for (action, state) in [
        (Action::Undo, &edited),
        (Action::Undo, &before),
        (Action::Redo, &edited),
        (Action::Redo, &master),
    ] {
        panel.ui.app.dispatch(action, &panel.ui.ctx);
        assert_eq!(panel.ui.session().document().manifest(), state);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Hosted.nota");
    ndms_storage::save_as(panel.ui.session().document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    for owner in ["tracks", "master"] {
        assert_eq!(reopened.manifest()[owner], master[owner]);
    }
}

impl Panel {
    fn device(&self) -> ndms_session::DeviceId {
        self.ui
            .session()
            .device_id(self.ui.session().track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap()
    }

    fn double_click(&mut self, at: Pos2) {
        self.ui.time += 1.;
        self.click(at);
        self.click(at);
    }

    fn dispatch(&mut self, command: Command) {
        self.ui.app.dispatch(
            Action::PanelCommands(self.ui.session().stamp(), vec![command]),
            &self.ui.ctx,
        );
    }
}

#[test]
fn missing_or_ambiguous_approvals_never_offer_a_parameter() {
    for case in [
        "missing",
        "other_plugin",
        "bypassed",
        "ambiguous",
        "removed",
    ] {
        let mut panel = Panel::new();
        let device = panel.device();
        match case {
            "missing" => panel.effects.clear(),
            "other_plugin" => {
                panel.effects[0] = ApprovedHostedAutomation::new(
                    HostedEffect::Track(device),
                    PluginId::Vst2(14),
                    "Test effect".into(),
                    48000,
                    true,
                    vec![(11, "Gain".into())],
                )
                .unwrap()
            }
            "bypassed" => panel.dispatch(Command::SetDeviceBypass {
                device,
                bypassed: true,
            }),
            "ambiguous" => panel.effects.push(panel.effects[0].clone()),
            "removed" => panel.dispatch(Command::RemoveDevice { device }),
            _ => unreachable!(),
        }
        let before = panel.ui.session().stamp();
        panel.select("Channel automation destination");
        let frame = panel.frame(vec![]);
        assert!(!visible(&frame, "Audio FX 1 · Test effect"), "{case}");
        assert_eq!(panel.ui.session().stamp(), before);
    }
}

#[test]
fn a_changed_parameter_between_press_and_release_is_not_selected() {
    let mut panel = Panel::new();
    panel.filter("Channel", "gain");
    let at = panel.find("Gain · 11");
    panel.frame(vec![
        Event::PointerMoved(at),
        pointer(at, PointerButton::Primary, true, Modifiers::NONE),
    ]);
    panel.effects[0] = ApprovedHostedAutomation::new(
        HostedEffect::Track(panel.device()),
        PLUGIN,
        "Test effect".into(),
        48000,
        true,
        vec![(100, "Gain".into())],
    )
    .unwrap();
    panel.frame(vec![pointer(
        at,
        PointerButton::Primary,
        false,
        Modifiers::NONE,
    )]);
    panel.find("Channel automation · Volume");
    assert!(!panel.ui.session().can_undo());
}

#[test]
fn losing_a_grant_during_drag_and_removing_a_selected_effect_cannot_write_volume() {
    let mut panel = Panel::new();
    let device = panel.device();
    panel.filter("Channel", "Mix");
    panel.select("Mix · 95");
    let at = panel.find("Channel automation · Mix");
    panel.double_click(at);
    let edited = panel.ui.session().document().manifest().clone();
    assert_eq!(
        edited["tracks"][0]["automation"][0]["pluginParamId"],
        "vst2-p95"
    );
    panel.ui.time += 1.;
    let to = at + vec2(32., 12.);
    panel.frame(vec![
        Event::PointerMoved(at),
        pointer(at, PointerButton::Primary, true, Modifiers::NONE),
    ]);
    panel.frame(vec![Event::PointerMoved(to)]);
    let grants = std::mem::take(&mut panel.effects);
    panel.frame(vec![pointer(
        to,
        PointerButton::Primary,
        false,
        Modifiers::NONE,
    )]);
    panel.find("Channel automation · Unavailable");
    panel.double_click(to);
    assert_eq!(panel.ui.session().document().manifest(), &edited);
    panel.effects = grants;
    panel.find("Channel automation · Mix");
    panel.dispatch(Command::RemoveDevice { device });
    let removed = panel.ui.session().stamp();
    panel.double_click(to);
    assert_eq!(panel.ui.session().stamp(), removed);
    panel.ui.app.dispatch(Action::Undo, &panel.ui.ctx);
    panel.find("Channel automation · Mix");
    assert_eq!(panel.ui.session().document().manifest(), &edited);
}

/// Nota: "Two points on one beat make a step" (ClipSectionOps.cpp:87).
#[test]
fn two_effect_points_on_one_beat_make_a_step() {
    let mut panel = Panel::new();
    panel.filter("Channel", "Gain");
    panel.select("Gain · 11");
    let at = panel.find("Channel automation · Gain");
    panel.double_click(at);
    panel.double_click(at + vec2(0., 15.));
    let points = &panel.ui.session().document().manifest()["tracks"][0]["automation"][0]["points"];
    assert_eq!(points.as_array().unwrap().len(), 2);
    assert_eq!(points[0]["beat"], points[1]["beat"]);
    assert_eq!(points[0]["value"], 0.5);
    assert!(points[1]["value"].as_f64().unwrap() < 0.5);
}

#[test]
fn a_point_beyond_the_event_budget_preserves_the_last_playable_curve() {
    let mut panel = Panel::new();
    panel.filter("Channel", "Gain");
    panel.select("Gain · 11");
    let at = panel.find("Channel automation · Gain");
    panel.double_click(at);
    let beat = panel.ui.session().document().manifest()["tracks"][0]["automation"][0]["points"][0]
        ["beat"]
        .as_f64()
        .unwrap();
    panel.ui.app.dispatch(Action::Undo, &panel.ui.ctx);
    let target = AutomationTarget::HostedEffect {
        effect: HostedEffect::Track(panel.device()),
        plugin: PLUGIN,
        parameter: 11,
    };
    // One lane needs two events per block, so 62 breakpoints fill the 64 events beside `beat`.
    let points: Vec<_> = (1..=62)
        .map(|frame| Command::SetAutomationPoint {
            target,
            beat: beat + f64::from(frame) / 24_000.0,
            point: Some(AutomationPoint {
                value: 0.0,
                curve: 0.0,
            }),
        })
        .collect();
    let session = &mut panel.ui.app.workspace.as_mut().unwrap().session;
    session.apply(session.stamp(), &points).unwrap();
    let full = session.document().manifest().clone();
    panel.double_click(at);
    assert_eq!(panel.ui.session().document().manifest(), &full);
}

impl Panel {
    fn drag(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
        self.ui.time += 1.;
        self.frame(vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, modifiers),
        ]);
        self.frame(vec![Event::PointerMoved(to)]);
        self.frame(vec![pointer(to, PointerButton::Primary, false, modifiers)]);
    }

    fn lift_range(&mut self, at: Pos2) {
        self.drag(at - vec2(60., 0.), at + vec2(60., 0.), Modifiers::SHIFT);
        self.drag(at, at - vec2(0., 8.), Modifiers::NONE);
    }
}

#[test]
fn a_blank_range_needs_a_known_value_before_it_can_be_shifted() {
    let mut panel = Panel::new();
    panel.filter("Channel", "Gain");
    panel.select("Gain · 11");
    let at = panel.find("Channel automation · Gain");
    panel.lift_range(at);
    assert!(!panel.ui.session().can_undo());
}

#[test]
fn a_long_parameter_list_is_filtered_past_the_viewport_and_escape_keeps_the_target() {
    let mut panel = Panel::new();
    panel.effects[0] = ApprovedHostedAutomation::new(
        HostedEffect::Track(panel.device()),
        PLUGIN,
        "Test effect".into(),
        48000,
        true,
        (0..1000).map(|id| (id, format!("Band {id}"))).collect(),
    )
    .unwrap();
    let filtered = panel.filter("Channel", "BAND 998");
    assert!(visible(&filtered, "Band 998 · 998"));
    assert!(!visible(&filtered, "Band 1 · 1"));
    panel.frame(vec![key(egui::Key::Escape, Modifiers::NONE)]);
    let after = panel.frame(vec![]);
    assert!(!visible(&after, "Filter parameters"));
    assert!(visible(&after, "Channel automation · Volume"));
    assert!(!panel.ui.session().can_undo());
}

#[test]
fn f1016_followed_effect_uses_the_same_editable_lane_as_the_picker() {
    for sidechain in [false, true] {
        let mut panel = Panel::with_manifest(|manifest| {
            if sidechain {
                manifest["tracks"][0]["devices"][0]["sidechainSource"] = json!(1);
                manifest["tracks"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":0}));
            }
        });
        let focus = crate::devices_editor::HostedFocus {
            track: panel.ui.session().track_id(0).unwrap(),
            stamp: panel.ui.session().stamp(),
            device: panel.device(),
            plugin: PLUGIN,
            parameter: 77,
            name: "Cutoff".into(),
            normalized: 0.4,
        };
        let workspace = panel.ui.app.workspace.as_mut().unwrap();
        assert!(
            workspace
                .arrangement
                .follow_hosted_control(&workspace.session, focus)
        );
        let at = panel.find("Channel automation · Cutoff");
        assert!(!panel.ui.session().can_undo());
        panel.double_click(at);
        let edited = panel.ui.session().document().manifest().clone();
        let lane = &edited["tracks"][0]["automation"][0];
        assert_eq!(lane["pluginParamId"], "vst2-p77", "sidechain {sidechain}");
        assert_eq!(lane["points"][0]["value"], 0.5);
        panel.filter("Channel", "cUto");
        panel.select("Cutoff · 77, automated");
        panel.double_click(at);
        let empty = panel.ui.session().document().manifest().clone();
        assert_eq!(empty["tracks"][0]["automation"][0]["points"], json!([]));
        assert_eq!(
            empty["tracks"][0]["devices"],
            edited["tracks"][0]["devices"]
        );
        panel.ui.app.dispatch(Action::Undo, &panel.ui.ctx);
        assert_eq!(panel.ui.session().document().manifest(), &edited);
        panel.ui.app.dispatch(Action::Redo, &panel.ui.ctx);
        assert_eq!(panel.ui.session().document().manifest(), &empty);
    }
}

/// ArrangementView.Automation.cs 1013-1024 and 1060-1089.
#[test]
fn learn_in_the_menu_asks_for_the_plug_in_and_a_touch_picks_its_parameter() {
    use crate::editor::LearnTarget;
    const LEARN: &str = "Learn (touch a control in the plug-in)";
    let mut panel = Panel::new();
    let session = panel.ui.session();
    let target = LearnTarget {
        track: session.track_id(0).unwrap(),
        device: panel.device(),
        plugin: PLUGIN,
    };
    let master = LearnTarget {
        track: ndms_session::TrackId::MASTER,
        device: session.master_audio_device_id(0).unwrap(),
        plugin: PLUGIN,
    };
    let touch = |panel: &mut Panel, target, parameter| {
        let ws = panel.ui.app.workspace.as_mut().unwrap();
        ws.arrangement.lanes.touched(target, parameter);
        panel.frame(vec![]);
    };
    for (owner, expected) in [("Channel", target), ("Master", master)] {
        panel.select(&format!("{owner} automation destination"));
        let menu = panel.find("Audio FX 1 · Test effect");
        panel.frame(vec![Event::PointerMoved(menu)]);
        panel.frame(vec![]);
        panel.select(LEARN);
        let lanes = &mut panel.ui.app.workspace.as_mut().unwrap().arrangement.lanes;
        assert_eq!(lanes.take_learn(), Some(expected), "{owner}");
        assert_eq!(lanes.take_learn(), None);
        assert!(!visible(&panel.frame(vec![]), LEARN), "the menu closes");
        panel.find(&format!("{owner} automation · Volume"));
        touch(&mut panel, expected, 77);
        panel.find(&format!("{owner} automation · Cutoff"));
        // The list has no parameter 78, so the lane keeps its target.
        touch(&mut panel, expected, 78);
        panel.find(&format!("{owner} automation · Cutoff"));
    }
    assert!(!panel.ui.session().can_undo());

    // The plug-in moves to the second slot while Learn listens.
    panel.dispatch(Command::InsertDevice {
        track: target.track,
        kind: DeviceKind::Audio,
        builtin_kind: 4,
        index: 0,
    });
    panel.frame(vec![]);
    touch(&mut panel, target, 95);
    let at = panel.find("Channel automation · Mix");
    panel.double_click(at);
    let lane = panel.ui.session().document().manifest()["tracks"][0]["automation"][0].clone();
    assert_eq!(lane["deviceIndex"], 1);
    assert_eq!(lane["pluginParamId"], "vst2-p95");
}

#[cfg(target_os = "linux")]
pub(super) mod vst;

#[test]
fn f1016_master_focus_replaces_tempo_and_respects_hidden_lanes() {
    let mut panel = Panel::with_manifest(|manifest| {
        manifest["master"]["automation"] =
            json!([{"target":6,"points":[{"beat":0.,"value":120.}]}]);
        manifest["master"]["devices"]
            .as_array_mut()
            .unwrap()
            .push(json!({"builtinKind":4}));
    });
    let focus = crate::devices_editor::HostedFocus {
        track: ndms_session::TrackId::MASTER,
        stamp: panel.ui.session().stamp(),
        device: panel.ui.session().master_audio_device_id(0).unwrap(),
        plugin: PLUGIN,
        parameter: 95,
        name: "Mix".into(),
        normalized: 0.25,
    };
    panel.find("Master tempo automation lane");
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    assert!(
        ws.arrangement
            .follow_hosted_control(&ws.session, focus.clone())
    );
    panel.find("Master automation · Mix");
    panel.find("Channel automation · Volume");
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    assert!(ws.arrangement.follow_automation_control(
        &ws.session,
        &ws.song,
        ndms_session::AutomationTarget::MasterDevice { index: 1, param: 0 }
    ));
    panel.find("Master automation · Gain");
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    ws.arrangement.set_automation_mode(false);
    assert!(
        !ws.arrangement
            .follow_hosted_control(&ws.session, focus.clone())
    );
    assert!(ws.arrangement.reveal_hosted_control(&ws.session, focus));
    assert!(ws.arrangement.master_selected);
    assert!(!ws.session.can_undo());
    let at = panel.find("Master automation · Mix");
    panel.double_click(at);
    let edited = panel.ui.session().document().manifest();
    assert_eq!(edited["master"]["automation"][0]["target"], 6);
    assert_eq!(
        edited["master"]["automation"][1]["pluginParamId"],
        "vst2-p95"
    );
    assert!(edited["tracks"][0]["automation"].is_null());
}

/// Every hardware move begins an automation write in Nota, which shows its lane
/// (ControlApplier.cs:62-69,117,231-254, ArrangementView.Automation.cs:158 at ea4778c2).
#[test]
fn f1016_a_hardware_move_shows_its_lane_except_the_master_fader() {
    let mut panel = Panel::with_manifest(|manifest| {
        manifest["tracks"][0]["devices"] = json!([{"builtinKind":4}]);
        manifest["master"] = json!({"devices":[],"automation":[
            {"target":6,"points":[{"beat":0.,"value":120.}]}
        ]});
    });
    let track = panel.ui.session().track_id(0).unwrap();
    let device = panel
        .ui
        .session()
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    panel.find("Channel automation · Volume");
    panel.find("Master tempo automation lane");
    for (command, lane) in [
        (
            Command::SetPan { track, value: 0.5 },
            "Channel automation · Pan",
        ),
        (
            Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.5,
            },
            "Channel automation · Gain",
        ),
        (
            Command::SetVolume { track, value: 0.5 },
            "Channel automation · Volume",
        ),
        (
            Command::SetMasterPan { pan: -0.5 },
            "Master automation · Pan",
        ),
        (
            Command::SetMasterVolume { volume: 0.5 },
            "Master automation · Pan",
        ),
    ] {
        let before = panel.ui.session().stamp();
        let ctx = panel.ui.ctx.clone();
        panel
            .ui
            .app
            .dispatch(Action::ControllerCommands(vec![command]), &ctx);
        assert_ne!(panel.ui.session().stamp(), before);
        panel.find(lane);
    }

    // Touching a fader shows its lane before the value moves.
    let ctx = panel.ui.ctx.clone();
    let pan = Command::SetPan { track, value: 0.25 };
    panel
        .ui
        .app
        .dispatch(Action::ControllerCommands(vec![pan]), &ctx);
    panel.find("Channel automation · Pan");
    let touch = crate::midi_monitor::profiles::ProfileAction::TouchFader(
        ndms_session::AutomationTarget::Volume { track },
        0,
    );
    panel
        .ui
        .app
        .dispatch_ordered_profile_action(&ctx, touch, 0, false);
    panel.find("Channel automation · Volume");

    // Outside automation mode the hidden lane keeps its parameter.
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    ws.arrangement.set_automation_mode(false);
    let ctx = panel.ui.ctx.clone();
    let pan = Command::SetPan { track, value: 0. };
    panel
        .ui
        .app
        .dispatch(Action::ControllerCommands(vec![pan]), &ctx);
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    ws.arrangement.set_automation_mode(true);
    panel.find("Channel automation · Volume");
}

#[test]
fn f0988_return_filter_and_touch_edit_the_same_lane_without_changing_other_owners() {
    let mut panel = Panel::with_manifest(|manifest| {
        let track = &mut manifest["tracks"][0];
        track["type"] = json!(2);
        track.as_object_mut().unwrap().remove("instrument");
        track["name"] = json!("Echo");
        track["automation"] = json!([{"target":3,"deviceIndex":0,"pluginParamId":"95",
            "points":[{"beat":1,"value":0.2}],"metadata":"retain"}]);
    });
    let before = panel.ui.session().document().manifest().clone();
    panel.filter("Echo", "mix");
    panel.select("Mix · 95, automated");
    let at = panel.find("Echo automation · Mix");
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    let track = ws.session.track_id(0).unwrap();
    let focus = crate::devices_editor::HostedFocus {
        track,
        stamp: ws.session.stamp(),
        device: ws.session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        plugin: PLUGIN,
        parameter: 95,
        name: "Mix".into(),
        normalized: 0.5,
    };
    assert!(
        ws.arrangement
            .follow_hosted_control(&ws.session, focus.clone())
    );
    assert!(!ws.session.can_undo());
    panel.double_click(at);
    let after = panel.ui.session().document().manifest().clone();
    assert_eq!(before["master"], after["master"]);
    let lanes = &after["tracks"][0]["automation"];
    assert_eq!(lanes.as_array().unwrap().len(), 1);
    assert_eq!(lanes[0]["points"].as_array().unwrap().len(), 2);
    assert_eq!(lanes[0]["pluginParamId"], "95");
    assert_eq!(lanes[0]["metadata"], "retain");
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    assert!(!ws.arrangement.follow_hosted_control(&ws.session, focus));
    panel.ui.app.dispatch(Action::Undo, &panel.ui.ctx);
    assert_eq!(panel.ui.session().document().manifest(), &before);
    panel.ui.app.dispatch(Action::Redo, &panel.ui.ctx);
    assert_eq!(panel.ui.session().document().manifest(), &after);
}

#[test]
fn f1016_touch_during_drag_keeps_only_the_exact_parameter_even_if_names_match() {
    for parameter in [77, 43] {
        let mut panel = Panel::new();
        panel.filter("Channel", "Cutoff");
        panel.select("Cutoff · 77");
        let at = panel.find("Channel automation · Cutoff");
        panel.double_click(at);
        let before = panel.ui.session().document().manifest().clone();
        let to = at + vec2(32., 12.);
        panel.ui.time += 1.;
        panel.frame(vec![
            Event::PointerMoved(at),
            pointer(at, PointerButton::Primary, true, Modifiers::NONE),
        ]);
        panel.frame(vec![Event::PointerMoved(to)]);
        let focus = crate::devices_editor::HostedFocus {
            stamp: panel.ui.session().stamp(),
            track: panel.ui.session().track_id(0).unwrap(),
            device: panel.device(),
            plugin: PLUGIN,
            parameter,
            name: "Cutoff".into(),
            normalized: 0.25,
        };
        let ws = panel.ui.app.workspace.as_mut().unwrap();
        assert!(ws.arrangement.follow_hosted_control(&ws.session, focus));
        panel.frame(vec![pointer(
            to,
            PointerButton::Primary,
            false,
            Modifiers::NONE,
        )]);
        let after = panel.ui.session().document().manifest();
        if parameter == 77 {
            let lanes = &after["tracks"][0]["automation"];
            assert_eq!(lanes.as_array().unwrap().len(), 1);
            assert_eq!(lanes[0]["pluginParamId"], "vst2-p77");
            assert!(lanes[0]["points"][0]["value"].as_f64().unwrap() < 0.5);
            panel.ui.app.dispatch(Action::Undo, &panel.ui.ctx);
            assert_eq!(panel.ui.session().document().manifest(), &before);
        } else {
            assert_eq!(after, &before);
        }
    }
}
