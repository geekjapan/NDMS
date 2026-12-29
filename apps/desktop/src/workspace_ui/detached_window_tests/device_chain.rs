// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const TOGGLE: &str = "Devices";
const BYPASS: &str = "Bypass Synth";
const PREFERENCE: &str = "Show devices in the detached clip editor";

#[derive(Default)]
struct Profile(BTreeMap<String, String>);

impl eframe::Storage for Profile {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

fn pointer_click(ui: &mut DesktopWindows, id: ViewportId, label: &str) {
    let bounds = ui.inspect(id, |out| control(out, label).1.bounds().unwrap());
    let pos = pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    for pressed in [true, false] {
        ui.frame(raw(
            id,
            true,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        ));
    }
    ui.idle(id);
}

#[test]
fn f2003_device_chain_edits_the_visible_clip_track_and_shares_history() {
    let mut ui = DesktopWindows::new();
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "bpm": 120.0,
            "tracks": [{
                "type": 1,
                "name": "Keys",
                "instrument": {"kind": 0},
                "midiClips": [{"startBeat": 0, "lengthBeats": 8, "notes": []}]
            }, {
                "type": 1,
                "name": "Other",
                "instrument": {"kind": 0}
            }]
        }))
        .unwrap();
    ui.app.replace(doc, &ui.ctx);
    ui.open_clip_and_mixer();
    let clip = clip_id();
    ui.click(clip, "Track mode");
    ui.click(ROOT, "Other");
    let workspace = ui.app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(1));

    let bypass = |ui: &DesktopWindows| ui.inspect(clip, |out| control(out, BYPASS).1.toggled());
    ui.inspect(clip, |out| {
        let roll = control(out, "Piano roll").1.bounds().unwrap();
        let card = control(out, BYPASS).1.bounds().unwrap();
        assert!(roll.y1 < card.y0);
        assert!(text_is_painted(out, "Keys"));
        assert!(!text_is_painted(out, "Other"));
    });
    assert_eq!(bypass(&ui), Some(Toggled::False));
    pointer_click(&mut ui, clip, BYPASS);
    assert_eq!(bypass(&ui), Some(Toggled::True));
    ui.click(ROOT, "Undo");
    assert_eq!(bypass(&ui), Some(Toggled::False));
    ui.click(ROOT, "Redo");
    assert_eq!(bypass(&ui), Some(Toggled::True));

    let button = ui.inspect(clip, |out| control(out, BYPASS).0);
    let mut close = raw(
        clip,
        true,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: button,
            data: None,
        })],
    );
    close
        .viewports
        .get_mut(&clip)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    let before = ui.app.workspace.as_ref().unwrap().session.stamp();
    ui.frame(close);
    ui.idle(ROOT);
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), before);
    assert!(!ui.root.viewport_output.contains_key(&clip));
    assert!(ui.root.viewport_output.contains_key(&mixer_id()));
}

#[test]
fn f2003_devices_visibility_persists_and_is_independent_of_the_root_dock() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let clip = clip_id();
    let shown = |ui: &DesktopWindows| ui.inspect(clip, |out| control(out, TOGGLE).1.toggled());
    assert_eq!(shown(&ui), Some(Toggled::True));

    let roll_bottom = |ui: &DesktopWindows| {
        ui.inspect(clip, |out| {
            out.platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    (node.label() == Some("Piano roll"))
                        .then(|| node.bounds())
                        .flatten()
                })
                .map(|bounds| bounds.y1)
                .reduce(f64::max)
                .expect("piano roll grid")
        })
    };
    let with_chain = roll_bottom(&ui);
    // The row has no headings, so its card stands for it (DeviceChainView.cs:230).
    assert!(ui.inspect(clip, |out| text_is_painted(out, "Synth")));
    pointer_click(&mut ui, clip, TOGGLE);
    assert_eq!(shown(&ui), Some(Toggled::False));
    assert!(roll_bottom(&ui) > with_chain);
    assert!(!ui.inspect(clip, |out| text_is_painted(out, "Synth")));
    assert!(ui.root.viewport_output.contains_key(&mixer_id()));
    let stamp = ui.app.workspace.as_ref().unwrap().session.stamp();
    ui.control(clip, "Dock clip editor", AccessAction::Click, None);
    ui.idle(ROOT);
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);

    ui.app.show_devices_detail();
    ui.idle(ROOT);
    assert_eq!(control(&ui.root, BYPASS).1.toggled(), Some(Toggled::False));
    let mut profile = Profile::default();
    eframe::App::save(&mut ui.app, &mut profile);
    ui.app.settings.current = Preferences::load(Some(&profile));
    ui.click(ROOT, "MIDI clip");
    ui.click(ROOT, "Open clip editor");
    ui.click(ROOT, "Float");
    assert_eq!(shown(&ui), Some(Toggled::False));

    ui.app.settings.open();
    ui.idle(ROOT);
    ui.click(ROOT, "Editing");
    assert_eq!(
        control(&ui.root, PREFERENCE).1.toggled(),
        Some(Toggled::False)
    );
    ui.click(ROOT, PREFERENCE);
    assert_eq!(shown(&ui), Some(Toggled::True));
    ui.click(ROOT, "Apply");
    assert_eq!(shown(&ui), Some(Toggled::True));
    let mut narrow = raw(clip, true, vec![]);
    narrow.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(390.0, 330.0)));
    ui.frame(narrow);
    ui.inspect(clip, |out| {
        let toggle = control(out, TOGGLE).1.bounds().unwrap();
        assert!(toggle.x1 < 390.0 && toggle.y1 < 330.0);
        // The list named the track, Keys. The row shows its cards alone.
        assert!(text_is_painted(out, "Synth"));
    });
}
