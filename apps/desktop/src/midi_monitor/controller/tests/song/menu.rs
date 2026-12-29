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
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let track = self.session.track_id(0).unwrap();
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
                    let response = ui.button("Level");
                    control_automation::Control {
                        session: &self.session,
                        track: Some(track),
                        key: AutomationLaneKey(0, -1, -1),
                        target: self.target,
                        reset: Command::SetVolume { track, value: 1. },
                    }
                    .show(ui, &response);
                });
            },
        )
    }

    fn open(&mut self, keyboard: bool) -> FullOutput {
        let initial = self.frame(vec![]);
        let (id, bounds) = node(&initial, "Level");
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
            (n.label().or(n.value())?.trim_end_matches(" ⏵") == label).then_some((*id, n.bounds()?))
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
        cc(106),
        LearnTarget::Fixed(track, Parameter::Solo),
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
