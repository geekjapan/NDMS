// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::json;

use super::*;

/// The first track holds the pad rack itself, or an Instrument Rack around it.
fn song(nested: bool) -> ProjectDocument {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        name: "Test pad".into(),
        trigger: 36,
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        ..Chain::default()
    });
    let (kind, state) = if nested {
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains.push(Chain {
            name: "Percussion".into(),
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        });
        (3, root)
    } else {
        (4, drum)
    };
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    doc.with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"name":"Kit","instrument":{"kind":kind,"state":state}}
    ]}))
    .unwrap()
}

struct Pads {
    ui: DesktopWindows,
    viewport: ViewportId,
}

impl Pads {
    fn new(nested: bool, detached: bool) -> Self {
        let mut ui = DesktopWindows::new();
        ui.app.settings.current.language = crate::settings::Language::English;
        ui.app.replace(song(nested), &ui.ctx);
        ui.app.inspector = crate::Inspector::Devices;
        ui.app.show_mixer = false;
        let track = ui.app.workspace.as_ref().unwrap().session.track_id(0);
        ui.app
            .dispatch(Action::SelectTrack(track.unwrap()), &ui.ctx);
        let mut test = Self { ui, viewport: ROOT };
        if nested {
            test.open("Instrument Rack");
            test.open("Percussion");
            test.open(if detached {
                "Drum Rack: Dedicated device editor"
            } else {
                "Drum Rack"
            });
        } else if detached {
            test.open("Drum Rack: Open this device in a separate window");
        } else {
            test.open("Drum Rack");
        }
        if detached {
            test.ui.idle(ROOT);
            test.viewport = test.ui.app.device_editor.detached_target().unwrap().0;
            assert_ne!(test.viewport, ROOT);
        }
        test.act("Test pad", AccessAction::ScrollIntoView);
        test
    }

    /// Wait until the control rests. A heading with the same text, or the text inside it, is
    /// not a control.
    fn until(&mut self, label: &str) -> (NodeId, egui::Pos2) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut last = None;
        loop {
            self.ui.idle(self.viewport);
            let found = self.ui.inspect(self.viewport, |output| {
                let tree = output.platform_output.accesskit_update.as_ref()?;
                let (id, node) = tree.nodes.iter().find(|(_, node)| {
                    use egui::accesskit::Role::{Label, TextRun};
                    !matches!(node.role(), Label | TextRun)
                        && node.label().or(node.value()).map(str::trim_end) == Some(label)
                })?;
                let bounds = node.bounds()?;
                let at = pos2(
                    ((bounds.x0 + bounds.x1) * 0.5) as f32,
                    ((bounds.y0 + bounds.y1) * 0.5) as f32,
                );
                Some((*id, at))
            });
            if let Some(at) = found
                && last == found
            {
                return at;
            }
            last = found;
            if Instant::now() >= deadline {
                let names: Vec<_> = self.ui.inspect(self.viewport, |output| {
                    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
                    tree.nodes
                        .iter()
                        .filter_map(|(_, node)| Some(node.label()?.to_owned()))
                        .collect()
                });
                panic!("missing {label:?} in {names:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn act(&mut self, label: &str, action: AccessAction) {
        let (target, _) = self.until(label);
        let request = ActionRequest {
            action,
            target,
            data: None,
        };
        let events = vec![Event::AccessKitActionRequest(request)];
        self.ui.frame(raw(self.viewport, true, events));
    }

    fn open(&mut self, label: &str) {
        self.act(label, AccessAction::Click);
    }

    /// Run one frame and return the pad that the keyboard output would receive.
    fn audition(&mut self, focused: bool, events: Vec<Event>) -> Option<(usize, u8)> {
        let input = raw(self.viewport, focused, events);
        let root = if self.viewport == ROOT {
            input
        } else {
            self.ui.children.borrow_mut().input = Some(input);
            raw(ROOT, !focused, vec![])
        };
        let mut heard = None;
        let app = &mut self.ui.app;
        let _ = self.ui.ctx.run(root, |ctx| {
            app.draw(ctx, &mut Vec::new());
            let session = &app.workspace.as_ref().unwrap().session;
            heard = crate::devices_editor::take_drum_audition(ctx, session);
        });
        heard
    }
}

fn button(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn f1613_f1621_pads_sound_while_held_in_nested_racks_and_separate_windows() {
    // Nota plays the note on the rack's track from every place the pads are drawn
    // (RackCardView.Drum.cs:267-280, RackCardView.cs:292-298).
    for (nested, detached) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut test = Pads::new(nested, detached);
        let (_, at) = test.until("Test pad");
        let place = format!("nested {nested}, detached {detached}");
        let stamp = test.ui.app.workspace.as_ref().unwrap().session.stamp();
        let press = || vec![Event::PointerMoved(at), button(at, true)];
        assert_eq!(test.audition(true, press()), Some((0, 36)), "{place}");
        for _ in 0..3 {
            assert_eq!(test.audition(true, vec![]), Some((0, 36)), "{place}");
        }
        assert_eq!(
            test.audition(true, vec![button(at, false)]),
            None,
            "{place}"
        );
        assert_eq!(test.audition(true, vec![]), None, "{place}");

        // Losing the window releases the pad, and coming back does not press it again.
        assert_eq!(test.audition(true, press()), Some((0, 36)), "{place}");
        let lost = vec![Event::WindowFocused(false)];
        assert_eq!(test.audition(false, lost), None, "{place}");
        assert_eq!(test.audition(true, vec![]), None, "{place}");
        test.audition(true, vec![button(at, false)]);
        assert_eq!(
            test.ui.app.workspace.as_ref().unwrap().session.stamp(),
            stamp
        );

        if detached {
            assert_eq!(test.audition(true, press()), Some((0, 36)), "{place}");
            test.ui.app.device_editor.close_windows();
            assert_eq!(test.audition(true, vec![]), None, "{place}");
        }
    }
}

#[test]
fn f1621_a_plugin_effect_joins_a_pad_from_the_detached_rack_and_the_window_stays() {
    use ndms_plugins::{PluginDescriptor, PluginId};

    for nested in [false, true] {
        let mut test = Pads::new(nested, true);
        let plugin = PluginId::Vst3([23; 16]);
        test.ui.app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
            sidechain: None,
            id: plugin,
            name: "Fixture Effect".into(),
            instrument: false,
            vendor: None,
            category: None,
            version: 1,
        }];
        let pad = |test: &Pads| {
            let session = &test.ui.app.workspace.as_ref().unwrap().session;
            let track = session.track_id(0).unwrap();
            let rack = session
                .device_id(track, ndms_session::DeviceKind::Instrument, 0)
                .unwrap();
            let root = session.rack_state(rack).unwrap();
            match root.chains[0].instrument.payload.rack() {
                Some(drum) => drum.chains[0].clone(),
                None => root.chains[0].clone(),
            }
        };
        let before = pad(&test);
        test.open("Chain");
        test.open("Add chain audio effect");
        let (_, menu) = test.until("Plug-ins ⏵");
        test.ui
            .frame(raw(test.viewport, true, vec![Event::PointerMoved(menu)]));
        let (_, entry) = test.until("Fixture Effect (VST3)");
        for pressed in [true, false] {
            let events = vec![Event::PointerMoved(entry), button(entry, pressed)];
            test.ui.frame(raw(test.viewport, true, events));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while pad(&test) == before {
            assert!(Instant::now() < deadline, "nested {nested}");
            test.ui.idle(test.viewport);
        }
        let after = pad(&test);
        assert_eq!(after.effects.len(), 1);
        assert_eq!(after.effects[0].plugin_id, plugin.to_string());
        assert!(after.effects[0].bypassed);
        assert_eq!(after.instrument, before.instrument);
        assert_eq!(after.trigger, 36);
        test.until("Add chain audio effect");
        assert!(test.ui.root.viewport_output.contains_key(&test.viewport));
    }
}
