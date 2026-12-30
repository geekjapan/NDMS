// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::control_automation;
use egui::{Event, FullOutput, Modifiers, PointerButton};
use ndms_session::{AutomationLaneKey, AutomationTarget};

struct Menu {
    ctx: Context,
    c: Controller,
    session: ProjectSession,
    target: AutomationTarget,
    draw: Option<fn(&mut egui::Ui, &ProjectSession)>,
}

impl Menu {
    fn new() -> Self {
        let session = song();
        let track = session.track_id(0).unwrap();
        Self {
            ctx: context(),
            c: controller(),
            session,
            target: AutomationTarget::Volume { track },
            draw: None,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let track = match self.target {
            AutomationTarget::Pan { track } | AutomationTarget::Volume { track } => track,
            _ => self.session.track_id(0).unwrap(),
        };
        self.c.sync_project(Some(&self.session));
        self.ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 800.),
                )),
                ..Default::default()
            },
            |ctx| {
                self.c.prepare_midi_cards(ctx, Some(&self.session));
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(draw) = self.draw {
                        return draw(ui, &self.session);
                    }
                    let response = ui.button("Level");
                    control_automation::Control {
                        session: &self.session,
                        track: Some(track),
                        key: match self.target {
                            AutomationTarget::Device { param, .. } => {
                                AutomationLaneKey(2, 0, param as i64)
                            }
                            AutomationTarget::Pan { .. } => AutomationLaneKey(1, -1, -1),
                            _ => AutomationLaneKey(0, -1, -1),
                        },
                        target: self.target,
                        reset: Command::SetVolume { track, value: 1. },
                    }
                    .show(ui, &response);
                });
            },
        )
    }

    fn open(&mut self, keyboard: bool) -> FullOutput {
        self.open_on("Level", keyboard)
    }

    fn open_on(&mut self, label: &str, keyboard: bool) -> FullOutput {
        // The mixer settles its strips in the second frame.
        self.frame(vec![]);
        let initial = self.frame(vec![]);
        let (id, bounds) = node(&initial, label);
        if keyboard {
            self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
                target: id,
                action: Action::Focus,
                data: None,
            })]);
            self.frame(vec![Event::Key {
                key: egui::Key::F10,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            }]);
        } else {
            let pos = egui::pos2(
                (bounds.x0 + bounds.x1) as f32 / 2.,
                (bounds.y0 + bounds.y1) as f32 / 2.,
            );
            for pressed in [true, false] {
                self.frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Secondary,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
        }
        self.frame(vec![])
    }

    fn choose(&mut self, frame: &FullOutput, label: &str) -> FullOutput {
        let target = node(frame, label).0;
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })]);
        self.frame(vec![])
    }

    fn assignments(&mut self, keyboard: bool) -> FullOutput {
        let menu = self.open(keyboard);
        assert!(node(&menu, "Show automation").1.y1 <= node(&menu, "Controller").1.y0);
        self.choose(&menu, "Controller")
    }

    fn take(&mut self, enabled: bool) -> Vec<Command> {
        self.c.poll(
            &self.ctx,
            Some(&self.session),
            self.session.track_id(0),
            enabled,
            &mut |_, _, _, _| {},
        )
    }

    fn apply(&mut self) {
        let commands = self.take(true);
        assert_eq!(commands.len(), 1);
        self.session
            .apply_manual(self.session.stamp(), &commands)
            .unwrap();
    }
}

fn node(frame: &FullOutput, label: &str) -> (egui::accesskit::NodeId, egui::accesskit::Rect) {
    let nodes = &frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    nodes
        .iter()
        .find_map(|(id, n)| {
            (n.label().or(n.value())?.trim_end_matches(" ⏵") == label
                && (label != "Cue gain" || n.role() == egui::accesskit::Role::Slider))
                .then_some((*id, n.bounds()?))
        })
        .unwrap_or_else(|| {
            panic!(
                "missing {label} in {:?}",
                nodes
                    .iter()
                    .filter_map(|(_, n)| n.label().or(n.value()))
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn f1009_controller_menu_reads_unbinds_restores_and_pins_the_mixer() {
    let mut m = Menu::new();
    let first = m.session.track_id(0).unwrap();
    let menu = m.assignments(false);
    node(&menu, "CC 105 · Ch 1");
    m.choose(&menu, "Unbind");
    m.apply();
    assert!(poll(&mut m.c, &m.session, &[[0xb0, 105, 127]]).is_empty());
    let menu = m.assignments(true);
    node(&menu, "Not bound");
    m.choose(&menu, "Back to default");
    m.apply();
    assert!(
        matches!(&*poll(&mut m.c,&m.session,&[[0xb0,105,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    let menu = m.assignments(false);
    let controls = m.choose(&menu, "Bind to");
    m.choose(&controls, "CC 106 · Ch 1");
    m.apply();
    let menu = m.assignments(true);
    node(&menu, "Pinned · CC 106 · Ch 1");
    let dir = tempfile::tempdir().unwrap();
    let copy =
        ndms_storage::save_as(m.session.document(), &dir.path().join("Mappings.nota")).unwrap();
    m.session.undo(m.session.stamp()).unwrap();
    assert!(
        matches!(&*poll(&mut m.c,&m.session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track!=first)
    );
    m.session.redo(m.session.stamp()).unwrap();
    assert!(
        matches!(&*poll(&mut m.c,&m.session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    let reopened = ProjectSession::new(copy);
    assert!(
        matches!(&*poll(&mut controller(),&reopened,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if Some(*track)==reopened.track_id(0))
    );
    assert!(
        m.c.learn_armed.is_none() && m.c.pending.is_none() && m.c.preferences.bindings.is_empty()
    );
}

#[test]
fn f1009_controller_menu_rejects_changes_after_disconnect_pause_or_a_new_revision() {
    for scenario in 0..5 {
        let mut m = Menu::new();
        let menu = m.assignments(false);
        m.choose(&menu, "Unbind");
        match scenario {
            0 => m.c.input = None,
            1 => m.c.listening_paused = true,
            2 => m.c.connect_input(Subscription::synthetic_for_test()),
            3 => m
                .session
                .apply_manual(
                    m.session.stamp(),
                    &[Command::SetPan {
                        track: m.session.track_id(0).unwrap(),
                        value: 0.3,
                    }],
                )
                .map(|_| ())
                .unwrap(),
            _ => {}
        }
        assert!(m.take(scenario != 4).is_empty());
        assert!(m.session.controller_overrides().is_empty());
    }
}

fn has_label(frame: &FullOutput, label: &str) -> bool {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, n)| {
            n.label()
                .or(n.value())
                .is_some_and(|s| s.trim_end_matches(" ⏵") == label)
        })
}

#[test]
fn f1009_controller_menu_leaves_active_learning_and_existing_bindings_alone() {
    let mut m = Menu::new();
    m.c.sync_project(Some(&m.session));
    m.c.arm(Some(LearnOrigin::Local));
    let frame = m.open(false);
    node(&frame, "Show automation");
    assert!(!has_label(&frame, "Controller"));
    assert!(m.c.learn_armed.is_some());

    let mut m = Menu::new();
    let track = m.session.track_id(0).unwrap();
    m.c.sync_project(Some(&m.session));
    let cc = |number| Control {
        kind: Kind::Cc,
        channel: 0,
        number,
    };
    m.c.preferences
        .bind(
            m.c.preferences.source.clone().unwrap(),
            cc(105),
            LearnTarget::Fixed(track, Parameter::Pan),
            &m.session,
            None,
        )
        .unwrap();
    let mapped = crate::midi_monitor::controller::song::bind(
        &m.session,
        cc(106).launch_source().unwrap(),
        LearnTarget::Fixed(track, Parameter::Solo),
        None,
    )
    .unwrap();
    m.session
        .apply_manual(m.session.stamp(), &[mapped])
        .unwrap();
    let menu = m.assignments(true);
    node(&menu, "Not bound");
    assert!(!has_label(&menu, "Unbind"));
    let controls = m.choose(&menu, "Bind to");
    for n in [105, 106] {
        assert!(!has_label(&controls, &format!("CC {n} · Ch 1")));
    }
    node(&controls, "CC 107 · Ch 1");
    assert_eq!(
        poll(&mut m.c, &m.session, &[[0xb0, 105, 127]]),
        [Command::SetPan { track, value: 1. }]
    );
    assert_eq!(m.c.preferences.bindings.len(), 1);
    assert_eq!(m.session.song_midi_mappings().count(), 1);
}

impl Menu {
    fn utility(session: ProjectSession) -> Self {
        let track = session.track_id(0).unwrap();
        let device = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let mut c = controller();
        c.sync_project(Some(&session));
        let knobs =
            crate::devices_editor::DeviceEditor::default().hardware_knobs(&session, track, None);
        c.set_device_knobs(knobs);
        Self {
            ctx: context(),
            c,
            session,
            target: AutomationTarget::Device { device, param: 0 },
            draw: None,
        }
    }
}

/// ControllerService.cs:283-291 offers no relative encoder: the KeyLab's jog wheel is CC 116.
#[test]
fn f1009_bind_to_leaves_out_the_jog_wheel() {
    let mut m = Menu::new();
    let menu = m.assignments(false);
    let controls = m.choose(&menu, "Bind to");
    node(&controls, "CC 107 · Ch 1");
    assert!(!has_label(&controls, "CC 116 · Ch 1"));
}

/// The controls with a learn binding in MainWindow.axaml.cs:219-221, MixerView.cs:1190-1191,
/// CueKey.cs:79 and MixerView.Cue.cs:112 have the Controller submenu.
#[test]
fn f1009_transport_and_mixer_buttons_show_and_change_their_hardware_control() {
    use crate::midi_monitor::{controller::tests::cue_learn::mixer, cue_learn};
    use ndms_session::ControllerTarget as Bound;

    let transport: fn(&mut egui::Ui, &ProjectSession) = |ui, _| {
        for button in cue_learn::Transport::ALL {
            let response = ui.button(button.label());
            cue_learn::transport_menu(ui, &response, button);
        }
    };
    let mixer: fn(&mut egui::Ui, &ProjectSession) = |ui, session| mixer(ui, session);
    type Draw = fn(&mut egui::Ui, &ProjectSession);
    type Case = (
        Draw,
        &'static str,
        fn(ndms_session::TrackId) -> Bound,
        &'static str,
    );
    let cases: [Case; 7] = [
        (transport, "Play", |_| Bound::Play, "CC 21 · Ch 1"),
        (transport, "Stop", |_| Bound::Stop, "CC 20 · Ch 1"),
        (transport, "Record", |_| Bound::Record, "CC 22 · Ch 1"),
        (mixer, "Mute Track 0", Bound::Mute, "Not bound"),
        (mixer, "Solo Track 0", Bound::Solo, "Not bound"),
        (mixer, "Cue Track 0", Bound::Cue, "Not bound"),
        (mixer, "Cue gain", |_| Bound::CueLevel, "Not bound"),
    ];
    for (draw, control, target, bound) in cases {
        let mut m = Menu::new();
        m.draw = Some(draw);
        let target = target(m.session.track_id(0).unwrap());
        let menu = m.open_on(control, false);
        // Controls with no menu of their own show the Controller items directly
        // (ControllerContextMenu.cs:57-61); others end with a Controller submenu.
        let menu = if has_label(&menu, "Controller") {
            m.choose(&menu, "Controller")
        } else {
            menu
        };
        node(&menu, bound);
        let controls = m.choose(&menu, "Bind to");
        m.choose(&controls, "CC 107 · Ch 1");
        assert!(
            matches!(&*m.take(true), [Command::SetControllerOverride {
                target: changed,
                change: Change::Pin { control, .. },
            }] if *changed == target && control == "cc:1:107"),
            "{control}"
        );
    }
}

#[test]
fn f1009_without_a_controller_a_mixer_button_opens_no_menu() {
    let mut m = Menu::new();
    m.draw = Some(crate::midi_monitor::controller::tests::cue_learn::mixer);
    m.c.input = None;
    let menu = m.open_on("Mute Track 0", false);
    assert!(!has_label(&menu, "Controller"));
}

#[test]
fn f1009_device_menu_moves_gain_unbinds_without_shifting_and_resets_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Pages.nota");
    let mut m = Menu::utility(utility_project(&bundle));
    let menu = m.assignments(false);
    node(&menu, "Knob 1");
    let knobs = m.choose(&menu, "Bind to");
    m.choose(&knobs, "Knob 2 — Balance");
    assert!(m.take(true).is_empty());
    m.c.project_saved(&m.session);
    let saved = std::fs::read(bundle.join("devicepages.json")).unwrap();
    let pages: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    let slots = &pages["types"]["builtin:fx:utility"][0]["params"];
    assert!(slots[0].is_null());
    assert_eq!(slots[1], "Gain");
    assert_eq!(slots[2], "Width");
    let mut m = Menu::utility(ProjectSession::new(
        ndms_project::ProjectDocument::open(&bundle).unwrap(),
    ));
    assert!(poll(&mut m.c, &m.session, &[[0xb0, 96, 127]]).is_empty());
    let moved = poll(&mut m.c, &m.session, &[[0xb0, 97, 127]]);
    assert!(
        matches!(&*moved, [Command::SetDeviceParameter { index: 0, .. }]),
        "{moved:?}"
    );
    m.session.apply_manual(m.session.stamp(), &moved).unwrap();
    m.session.undo(m.session.stamp()).unwrap();
    m.session.redo(m.session.stamp()).unwrap();
    let menu = m.assignments(true);
    node(&menu, "Knob 2");
    m.choose(&menu, "Unbind");
    assert!(m.take(true).is_empty());
    assert!(poll(&mut m.c, &m.session, &[[0xb0, 97, 0]]).is_empty());
    assert!(matches!(
        &*poll(&mut m.c, &m.session, &[[0xb0, 98, 0]]),
        [Command::SetDeviceParameter { index: 2, .. }]
    ));
    let menu = m.assignments(false);
    node(&menu, "Not bound");
    m.choose(&menu, "Reset pages");
    assert!(m.take(true).is_empty());
    assert!(matches!(
        &*poll(&mut m.c, &m.session, &[[0xb0, 96, 0]]),
        [Command::SetDeviceParameter { index: 0, .. }]
    ));
    m.c.project_saved(&m.session);
    assert!(!bundle.join("devicepages.json").exists());
}

fn utility_project(bundle: &std::path::Path) -> ProjectSession {
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"name":"Channel","devices":[{"builtinKind":4,"params":[0.,0.,1.]}]}]
        }))
        .unwrap();
    ProjectSession::new(ndms_storage::save_as(&doc, bundle).unwrap())
}

#[test]
fn f1009_device_menu_keeps_local_pages_separate_and_preserves_unknown_or_changed_files() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Test.nota");
    let path = bundle.join("devicepages.json");
    let mut m = Menu::utility(utility_project(&bundle));
    let menu = m.assignments(false);
    m.choose(&menu, "Unbind");
    assert!(m.take(true).is_empty());
    let mut storage = Storage::default();
    m.c.save(&mut storage);
    let other = dir.path().join("Other.nota");
    let mut local = Menu::utility(utility_project(&other));
    local.c.pages.load(Some(&storage));
    assert!(poll(&mut local.c, &local.session, &[[0xb0, 96, 127]]).is_empty());
    let source = json!({"format":1,"types":{"builtin:fx:utility":[{"name":"First","params":["Gain"]},{"name":"Second","params":[null,"Width"]}],"plugin:untouched":[{"params":[null,"id:30"]}]}});
    std::fs::write(&path, source.to_string()).unwrap();
    m.c.project_saved(&m.session);
    assert!(
        m.c.error
            .as_ref()
            .is_some_and(|s| s.contains("changed on disk"))
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source.to_string());
    let mut project = Menu::utility(ProjectSession::new(
        ndms_project::ProjectDocument::open(&bundle).unwrap(),
    ));
    project.c.pages.load(Some(&storage));
    let turn = |m: &mut Menu| poll(&mut m.c, &m.session, &[[0xb0, 96, 127]]);
    assert!(matches!(
        &*turn(&mut project),
        [Command::SetDeviceParameter { index: 0, .. }]
    ));
    project.c.step_knob_page(1);
    let menu = project.assignments(true);
    node(&menu, "Not bound");
    let knobs = project.choose(&menu, "Bind to");
    project.choose(&knobs, "Knob 1");
    assert!(project.take(true).is_empty());
    project.c.project_saved(&project.session);
    let copy: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        copy["types"]["plugin:untouched"],
        source["types"]["plugin:untouched"]
    );
    let pages = &copy["types"]["builtin:fx:utility"];
    assert!(pages[0]["params"][0].is_null());
    assert_eq!(pages[1]["params"][0], "Gain");
    assert_eq!(pages[1]["params"][1], "Width");
    assert_eq!(pages[1]["name"], "Second");
    for file in [
        r#"{"format":2,"types":{}}"#,
        r#"{"format":1,"unknown":true,"types":{}}"#,
        "invalid",
    ] {
        std::fs::write(&path, file).unwrap();
        let mut blocked = Menu::utility(ProjectSession::new(
            ndms_project::ProjectDocument::open(&bundle).unwrap(),
        ));
        let menu = blocked.open(false);
        node(&menu, "Show automation");
        assert!(!has_label(&menu, "Controller"));
        blocked.c.project_saved(&blocked.session);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), file);
    }
}

#[test]
fn f1009_controller_menu_follows_mode_and_bank_and_drops_a_stale_choice() {
    use crate::midi_monitor::profiles::Mode;
    let mut m = Menu::new();
    let track = m.session.track_id(4).unwrap();
    m.target = AutomationTarget::Pan { track };
    m.c.sync_project(Some(&m.session));
    m.c.profile.set_mode(Mode::Pan);
    m.c.profile.follow_track(11);
    let menu = m.assignments(true);
    node(&menu, "CC 96 · Ch 1");
    assert_eq!(
        poll(&mut m.c, &m.session, &[[0xb0, 96, 127]]),
        [Command::SetPan { track, value: 1. }]
    );
    m.choose(&menu, "Unbind");
    m.c.profile.set_mode(Mode::Volume);
    assert!(m.take(true).is_empty());
    assert_eq!(
        poll(&mut m.c, &m.session, &[[0xb0, 96, 127]]),
        [Command::SetVolume { track, value: 1.5 }]
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn f1009_saving_only_a_controller_page_updates_an_unchanged_working_copy() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Pages.nota");
    let project = utility_project(&bundle);
    let ctx = context();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.replace(project.document().clone(), &ctx);
    app.update_save_location(false);
    let workspace = app.workspace.as_mut().unwrap();
    assert!(!workspace.session.is_dirty() && workspace.session.is_saved_revision());
    let mut m = Menu::utility(std::mem::replace(&mut workspace.session, song()));
    let menu = m.assignments(false);
    m.choose(&menu, "Unbind");
    assert!(m.take(true).is_empty());
    workspace.session = m.session;
    app.midi_monitor.controller = m.c;
    assert!(app.save_working_copy(&ctx));
    let path = bundle.join("devicepages.json");
    assert!(
        path.is_file(),
        "saving page changes must not depend on unrelated song edits"
    );
    let pages: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(pages["types"]["builtin:fx:utility"][0]["params"][0].is_null());
}
