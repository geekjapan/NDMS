// SPDX-License-Identifier: AGPL-3.0-only

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use egui::{
    Event, FullOutput, Modifiers, RawInput, Shape, ViewportEvent, ViewportInfo,
    accesskit::{Action as AccessAction, ActionData, ActionRequest, Node, NodeId, Toggled},
};

use super::*;

mod clip_scope;
mod controller_focus;
mod controller_pages;
mod detail_window;
mod device_chain;
mod devices;
mod grid;
mod modular;
mod pads;
mod worn_paint;

const ROOT: ViewportId = ViewportId::ROOT;

fn mixer_id() -> ViewportId {
    ViewportId::from_hash_of("detached-mixer")
}

fn clip_id() -> ViewportId {
    ViewportId::from_hash_of("detached-clip-editor")
}

#[derive(Default)]
struct Children {
    input: Option<RawInput>,
    output: BTreeMap<ViewportId, FullOutput>,
}

struct DesktopWindows {
    ctx: Context,
    app: Desktop,
    children: Rc<RefCell<Children>>,
    root: FullOutput,
}

impl DesktopWindows {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        ctx.set_embed_viewports(false);

        let children = Rc::new(RefCell::new(Children::default()));
        Context::set_immediate_viewport_renderer({
            let children = Rc::downgrade(&children);
            move |ctx, viewport| {
                let children = children.upgrade().unwrap();
                let id = viewport.ids.this;
                let mut input = {
                    let mut state = children.borrow_mut();
                    if state
                        .input
                        .as_ref()
                        .is_some_and(|input| input.viewport_id == id)
                    {
                        state.input.take().unwrap()
                    } else {
                        raw(id, false, vec![])
                    }
                };
                input.screen_rect.get_or_insert_with(|| {
                    Rect::from_min_size(egui::Pos2::ZERO, viewport.builder.inner_size.unwrap())
                });
                input.viewports.entry(id).or_default().parent = Some(viewport.ids.parent);
                let output = ctx.run(input, viewport.viewport_ui_cb);
                children.borrow_mut().output.insert(id, output);
            }
        });

        let mut app = Desktop::empty(None, vec![]);
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "bpm": 120.0,
                "tracks": [{
                    "type": 1,
                    "name": "Keys",
                    "instrument": {"kind": 0},
                    "devices": [{"builtinKind": 0}],
                    "midiClips": [{"startBeat": 0, "lengthBeats": 8, "notes": []}]
                }]
            }))
            .unwrap();
        app.replace(doc, &ctx);
        Self {
            ctx,
            app,
            children,
            root: FullOutput::default(),
        }
    }

    fn frame(&mut self, input: RawInput) {
        self.frame_with(input, Desktop::dispatch);
    }

    fn frame_with(
        &mut self,
        input: RawInput,
        mut dispatch: impl FnMut(&mut Desktop, Action, &Context),
    ) {
        let target = input.viewport_id;
        let focused = input.focused;
        let root_input = if target == ROOT {
            input
        } else {
            self.children.borrow_mut().input = Some(input);
            raw(ROOT, !focused, vec![])
        };
        self.children.borrow_mut().output.clear();
        self.root = self.ctx.run(root_input, |ctx| {
            self.app.tick(ctx);
            let mut shortcuts = Vec::new();
            let mut actions = Vec::new();
            self.app.shortcuts(ctx, &mut shortcuts);
            self.app.draw(ctx, &mut actions);
            self.app.typing_input(ctx);
            actions.extend(shortcuts);
            for action in actions {
                dispatch(&mut self.app, action, ctx);
            }
        });
        assert!(self.children.borrow().input.is_none());
    }

    fn idle(&mut self, id: ViewportId) {
        self.frame(raw(id, true, vec![]));
    }

    fn control(
        &mut self,
        id: ViewportId,
        label: &str,
        action: AccessAction,
        data: Option<ActionData>,
    ) {
        let target = self.inspect(id, |output| control(output, label).0);
        self.frame(raw(
            id,
            true,
            vec![Event::AccessKitActionRequest(ActionRequest {
                action,
                target,
                data,
            })],
        ));
    }

    fn click(&mut self, id: ViewportId, label: &str) {
        self.control(id, label, AccessAction::Click, None);
        self.idle(id);
    }

    fn shortcut(&mut self, id: ViewportId, button: Key, modifiers: Modifiers) {
        self.frame(raw(id, true, vec![key(button, modifiers)]));
        self.idle(id);
    }

    fn inspect<T>(&self, id: ViewportId, f: impl FnOnce(&FullOutput) -> T) -> T {
        if id == ROOT {
            f(&self.root)
        } else {
            f(&self.children.borrow().output[&id])
        }
    }

    fn open_clip_and_mixer(&mut self) {
        self.idle(ROOT);
        self.click(ROOT, "Pop out");
        self.click(ROOT, "MIDI clip");
        self.click(ROOT, "Open clip editor");
        self.click(ROOT, "Float");
        assert!(self.root.viewport_output.contains_key(&mixer_id()));
        assert!(self.root.viewport_output.contains_key(&clip_id()));
    }
}

fn raw(id: ViewportId, focused: bool, events: Vec<Event>) -> RawInput {
    let mut input = RawInput {
        viewport_id: id,
        focused,
        events,
        screen_rect: (id == ROOT)
            .then(|| Rect::from_min_size(egui::Pos2::ZERO, vec2(1440.0, 1000.0))),
        ..Default::default()
    };
    input.viewports.insert(
        id,
        ViewportInfo {
            focused: Some(focused),
            ..Default::default()
        },
    );
    input
}

fn control<'a>(output: &'a FullOutput, label: &str) -> (NodeId, &'a Node) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| node.label().or(node.value()).map(str::trim_end) == Some(label))
        // The status line can say what a button is called, such as "Undo".
        .min_by_key(|(_, node)| {
            matches!(
                node.role(),
                egui::accesskit::Role::Label | egui::accesskit::Role::TextRun
            )
        })
        .map(|(id, node)| (*id, node))
        .unwrap_or_else(|| panic!("missing {label:?}"))
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn text_is_painted(output: &FullOutput, label: &str) -> bool {
    output
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label))
}

fn piano_cursor(output: &FullOutput) -> f32 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::LineSegment { points, stroke }
                if stroke.color == color(AMBER) && points[0].x == points[1].x =>
            {
                Some(points[0].x)
            }
            _ => None,
        })
        .expect("Piano roll playhead")
}

#[test]
fn closing_the_mixer_window_remembers_its_placement_until_dock_is_chosen() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Stereo Map");
    ui.click(ROOT, "Pop out");
    assert!(ui.root.viewport_output.contains_key(&mixer_id()));
    let mut close = raw(mixer_id(), true, vec![]);
    close
        .viewports
        .get_mut(&mixer_id())
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    ui.frame(close);
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&mixer_id()));
    assert!(!text_is_painted(&ui.root, "Pop out"));
    assert_eq!(control(&ui.root, "Mixer").1.toggled(), Some(Toggled::False));
    ui.click(ROOT, "Mixer");
    ui.inspect(mixer_id(), |out| {
        assert_eq!(control(out, "Stereo Map").1.toggled(), Some(Toggled::True))
    });
    ui.frame(raw(
        mixer_id(),
        true,
        vec![key(Key::Escape, Modifiers::NONE)],
    ));
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&mixer_id()));
    ui.click(ROOT, "Mixer");
    ui.control(mixer_id(), "Dock mixer", AccessAction::Click, None);
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&mixer_id()));
    assert_eq!(
        control(&ui.root, "Stereo Map").1.toggled(),
        Some(Toggled::True)
    );
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn floating_mixer_updates_its_minimum_without_resizing_the_user_window() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Pop out");
    let mixer = mixer_id();
    ui.idle(mixer);
    let limits = |ui: &DesktopWindows| {
        let window = &ui.root.viewport_output[&mixer].builder;
        (window.min_inner_size.unwrap(), window.inner_size.unwrap())
    };
    let (strips, initial) = limits(&ui);
    assert!(initial.y >= strips.y);
    ui.click(mixer, "Stereo Map");
    ui.idle(mixer);
    let (map, size) = limits(&ui);
    assert_eq!(map.x, strips.x);
    assert!((map.y - strips.y - 16.).abs() < 1., "{map:?} {strips:?}");
    assert_eq!(size, initial);
    ui.click(mixer, "Strips");
    ui.idle(mixer);
    assert_eq!(limits(&ui), (strips, initial));
}

#[test]
fn a_floating_mixer_shorter_than_its_minimum_scrolls_to_the_pan_law() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Pop out");
    let mixer = mixer_id();
    ui.idle(mixer);
    // Tiling window managers may give a window less than the size it asked for.
    let short = Rect::from_min_size(egui::Pos2::ZERO, vec2(720., 252.));
    let frame = |ui: &mut DesktopWindows, events| {
        let mut input = raw(mixer, true, events);
        input.screen_rect = Some(short);
        ui.frame(input);
    };
    frame(&mut ui, vec![]);
    let dock = ui.inspect(mixer, |out| control(out, "Dock mixer").1.bounds().unwrap());
    let inside = egui::pos2(short.center().x, dock.y1 as f32 + 24.);
    frame(
        &mut ui,
        vec![
            Event::PointerMoved(inside),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -600.),
                modifiers: Modifiers::NONE,
            },
        ],
    );
    for _ in 0..10 {
        frame(&mut ui, vec![]);
    }
    for label in ["Compact", "Stereo", "MIDI routes"] {
        let painted = ui.inspect(mixer, |out| {
            out.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text() == label
                        && shape.clip_rect.intersect(short)
                            .contains_rect(text.visual_bounding_rect()))
            })
        });
        assert!(painted, "{label} is out of reach at 252 px");
    }
    let header = ui.inspect(mixer, |out| control(out, "Dock mixer").1.bounds().unwrap());
    assert_eq!(header, dock);
}

#[test]
fn detached_mixer_and_clip_editor_edit_and_share_one_history() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let muted =
        |ui: &DesktopWindows| ui.inspect(mixer_id(), |out| control(out, "Mute Keys").1.toggled());
    let notes = |ui: &DesktopWindows, count: usize| {
        let expected = count.to_string();
        let property = control(&ui.root, "MIDI notes").1.bounds().unwrap();
        assert!(
            ui.root
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some(expected.as_str())
                    && node.bounds().is_some_and(
                        |value| value.x0 > property.x1 && (value.y0 - property.y0).abs() < 2.0
                    )),
            "Inspector must display {expected} MIDI notes"
        );
    };
    let history = |ui: &DesktopWindows, undo: bool, redo: bool| {
        assert_eq!(control(&ui.root, "Undo").1.is_disabled(), !undo);
        assert_eq!(control(&ui.root, "Redo").1.is_disabled(), !redo);
    };

    history(&ui, false, false);
    ui.click(ROOT, "M");
    assert_eq!(muted(&ui), Some(Toggled::True));
    history(&ui, false, false);
    ui.click(mixer_id(), "Mute Keys");
    assert_eq!(muted(&ui), Some(Toggled::False));
    history(&ui, false, false);
    ui.click(clip_id(), "Add note");
    notes(&ui, 1);
    history(&ui, true, false);

    ui.click(mixer_id(), "Mute Keys");
    ui.shortcut(mixer_id(), Key::Z, Modifiers::COMMAND);
    notes(&ui, 0);
    assert_eq!(muted(&ui), Some(Toggled::True));
    history(&ui, false, true);
    ui.click(mixer_id(), "Mute Keys");
    assert_eq!(muted(&ui), Some(Toggled::False));
    history(&ui, false, true);

    ui.click(ROOT, "Redo");
    notes(&ui, 1);
    assert_eq!(muted(&ui), Some(Toggled::False));
    ui.shortcut(clip_id(), Key::Z, Modifiers::COMMAND);
    notes(&ui, 0);
    ui.shortcut(mixer_id(), Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    notes(&ui, 1);
    history(&ui, true, false);

    ui.frame(raw(
        clip_id(),
        false,
        vec![Event::WindowFocused(false), key(Key::Z, Modifiers::COMMAND)],
    ));
    notes(&ui, 1);
    for (id, control) in [(clip_id(), "Add note"), (mixer_id(), "Mute Keys")] {
        let target = ui.inspect(id, |out| self::control(out, control).0);
        let mut close = raw(
            id,
            true,
            vec![Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target,
                data: None,
            })],
        );
        close
            .viewports
            .get_mut(&id)
            .unwrap()
            .events
            .push(ViewportEvent::Close);
        ui.frame(close);
        ui.idle(ROOT);
        assert!(!ui.root.viewport_output.contains_key(&id));
    }
    notes(&ui, 1);
    assert!(text_is_painted(&ui.root, "Close dock"));
    history(&ui, true, false);
    ui.click(ROOT, "Undo");
    notes(&ui, 0);
}

#[test]
fn detached_device_editor_uses_the_root_history() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    assert_ne!(
        control(&ui.root, "Audio output and MIDI ports").0,
        control(&ui.root, "Devices").0
    );
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    let bypass =
        |ui: &DesktopWindows| ui.inspect(device, |out| control(out, "Bypass Synth").1.toggled());
    assert_eq!(bypass(&ui), Some(Toggled::False));
    ui.click(device, "Bypass Synth");
    assert_eq!(bypass(&ui), Some(Toggled::True));
    ui.click(ROOT, "Undo");
    assert_eq!(bypass(&ui), Some(Toggled::False));
    ui.shortcut(device, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(bypass(&ui), Some(Toggled::True));
    ui.shortcut(device, Key::Z, Modifiers::COMMAND);
    assert_eq!(bypass(&ui), Some(Toggled::False));
    let dock = ui.inspect(device, |out| control(out, "Dock device editor").0);
    ui.frame(raw(
        device,
        true,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: dock,
            data: None,
        })],
    ));
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&device));
    let origin = control(&ui.root, "Synth: Open this device in a separate window").0;
    assert_eq!(
        ui.root
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        origin
    );
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn detached_mixer_and_piano_roll_show_the_shared_transport_while_playing() {
    use std::time::{Duration, Instant};

    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let cursor = |ui: &DesktopWindows| ui.inspect(clip_id(), piano_cursor);
    let mixer_beat = |ui: &DesktopWindows, label: &str| {
        ui.inspect(mixer_id(), |out| text_is_painted(out, label))
    };
    let origin = cursor(&ui);
    assert!(mixer_beat(&ui, "1.00 beat"));
    ui.control(
        ROOT,
        "Playhead beat",
        AccessAction::SetValue,
        Some(ActionData::NumericValue(3.0)),
    );
    ui.idle(ROOT);
    assert_eq!(
        control(&ui.root, "Playhead beat").1.numeric_value(),
        Some(3.0)
    );
    assert!(mixer_beat(&ui, "3.00 beat"));
    let pixels_per_beat = (cursor(&ui) - origin) / 2.0;
    assert!(pixels_per_beat > 0.0);

    ui.shortcut(clip_id(), Key::Home, Modifiers::NONE);
    assert_eq!(
        control(&ui.root, "Playhead beat").1.numeric_value(),
        Some(1.0)
    );
    assert!(mixer_beat(&ui, "1.00 beat"));
    assert_eq!(cursor(&ui), origin);

    ui.app
        .playback
        .prepare_test_output(
            &ui.ctx,
            &ui.app.workspace.as_ref().unwrap().session,
            Some(0.0),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        ui.idle(mixer_id());
        assert_eq!(ui.app.playback.error, None);
        let beat = control(&ui.root, "Playhead beat")
            .1
            .numeric_value()
            .unwrap();
        if beat > 1.2 {
            assert!(text_is_painted(&ui.root, "Pause"));
            assert!(mixer_beat(&ui, &format!("{beat:.2} beat")));
            let expected_x = origin + (beat - 1.0) as f32 * pixels_per_beat;
            assert!((cursor(&ui) - expected_x).abs() <= 1.0);
            break;
        }
        assert!(Instant::now() < deadline, "software clock did not advance");
        std::thread::sleep(Duration::from_millis(5));
    }

    let press_space = |ui: &mut DesktopWindows, modifiers| {
        let down = key(Key::Space, modifiers);
        let mut up = down.clone();
        if let Event::Key { pressed, .. } = &mut up {
            *pressed = false;
        }
        ui.frame(raw(mixer_id(), true, vec![down]));
        ui.frame(raw(mixer_id(), true, vec![up]));
    };
    ui.control(mixer_id(), "Dock mixer", AccessAction::Focus, None);
    press_space(&mut ui, Modifiers::SHIFT);
    assert!(ui.root.viewport_output.contains_key(&mixer_id()));
    assert!(!ui.app.playback.playing);
    assert!(ui.app.playback.beat > 0.2);
    let paused = ui.app.playback.beat;
    press_space(&mut ui, Modifiers::NONE);
    assert!(
        ui.app.playback.playing,
        "ready={}, error={:?}",
        ui.app.play_ready(),
        ui.app.playback.error
    );
    press_space(&mut ui, Modifiers::NONE);
    assert!(!ui.app.playback.playing);
    assert_eq!(ui.app.playback.beat, paused);

    ui.shortcut(clip_id(), Key::Enter, Modifiers::NONE);
    assert_eq!(
        control(&ui.root, "Playhead beat").1.numeric_value(),
        Some(1.0)
    );
    assert!(mixer_beat(&ui, "1.00 beat"));
    assert_eq!(cursor(&ui), origin);
}

#[test]
fn detached_copy_and_paste_share_timeline_selection_and_undo() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.idle(mixer_id());
    let clips = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["midiClips"]
            .as_array()
            .unwrap()
            .len()
    };
    let click = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["metronomeOn"]
            .as_bool()
            .unwrap_or(false)
    };
    assert_eq!(clips(&ui), 1);
    ui.frame(raw(
        mixer_id(),
        true,
        vec![Event::Copy, key(Key::C, Modifiers::COMMAND)],
    ));
    ui.frame(raw(
        clip_id(),
        true,
        vec![Event::Paste(String::new()), key(Key::V, Modifiers::COMMAND)],
    ));
    assert_eq!(clips(&ui), 2);
    ui.shortcut(mixer_id(), Key::Z, Modifiers::COMMAND);
    assert_eq!(clips(&ui), 1);
    assert!(!click(&ui));
    ui.shortcut(clip_id(), Key::M, Modifiers::COMMAND);
    assert!(click(&ui));
    ui.shortcut(mixer_id(), Key::M, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(click(&ui));
}

#[test]
fn detached_record_and_transport_respect_window_focus_ime_and_settings() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();

    let keys = || {
        vec![
            key(Key::R, Modifiers::COMMAND),
            key(Key::Period, Modifiers::COMMAND),
            key(Key::Space, Modifiers::NONE),
            key(Key::Enter, Modifiers::NONE),
        ]
    };
    let mut observed = Vec::new();
    let mut capture = |_: &mut Desktop, action, _: &Context| {
        observed.push(match action {
            Action::Recording(crate::record::RecordingAction::Toggle) => "Record",
            Action::Recording(crate::record::RecordingAction::RetryTake) => "Retake",
            Action::PlayStop => "Play",
            Action::Stop => "Stop",
            _ => "Other",
        });
    };
    let mut composition = vec![Event::Ime(egui::ImeEvent::Preedit("あ".into()))];
    composition.extend(keys());
    ui.frame_with(raw(clip_id(), true, composition), &mut capture);
    ui.frame_with(raw(clip_id(), true, keys()), &mut capture);
    ui.frame_with(raw(clip_id(), false, keys()), &mut capture);
    ui.app.settings.open();
    ui.frame_with(raw(mixer_id(), true, keys()), &mut capture);
    assert!(observed.is_empty());

    // Use a newly focused child so repeats from the prior viewport cannot start a command.
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.frame_with(raw(mixer_id(), true, keys()), |_, action, _| {
        observed.push(match action {
            Action::Recording(crate::record::RecordingAction::Toggle) => "Record",
            Action::Recording(crate::record::RecordingAction::RetryTake) => "Retake",
            Action::PlayStop => "Play",
            Action::Stop => "Stop",
            _ => "Other",
        });
    });
    assert_eq!(observed, ["Play", "Stop", "Record", "Retake"]);
}

#[test]
fn detached_computer_keyboard_uses_nota_pitches_and_releases_on_viewport_transfer() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    for (semitone, button) in [
        Key::A,
        Key::W,
        Key::S,
        Key::E,
        Key::D,
        Key::F,
        Key::T,
        Key::G,
        Key::Y,
        Key::H,
        Key::U,
        Key::J,
        Key::K,
    ]
    .into_iter()
    .enumerate()
    {
        ui.frame(raw(mixer_id(), true, vec![key(button, Modifiers::NONE)]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 1 << (60 + semitone));
        let mut release = key(button, Modifiers::SHIFT);
        if let Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        ui.frame(raw(mixer_id(), true, vec![release]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 0);
    }
    ui.frame(raw(mixer_id(), true, vec![key(Key::A, Modifiers::NONE)]));
    assert_eq!(ui.app.playback.keyboard_pitches(), 1 << 60);
    ui.frame(raw(clip_id(), true, vec![key(Key::S, Modifiers::NONE)]));
    assert_eq!(ui.app.playback.keyboard_pitches(), 1 << 62);
    ui.frame(raw(ROOT, true, vec![]));
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
    ui.frame(raw(
        mixer_id(),
        true,
        vec![key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT)],
    ));
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
}

#[test]
fn transport_remaps_apply_once_in_root_and_detached_windows() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let mut document = serde_json::to_value(&ui.app.settings.current).unwrap();
    for (id, key) in [
        ("Play", Key::F4),
        ("Stop", Key::F5),
        ("Record", Key::F6),
        ("Metronome", Key::F7),
    ] {
        document["shortcuts"][id] =
            serde_json::to_value(egui::KeyboardShortcut::new(Modifiers::NONE, key)).unwrap();
    }
    ui.app.settings.current = serde_json::from_value(document).unwrap();

    for viewport in [ROOT, mixer_id(), clip_id()] {
        let mut observed = Vec::new();
        let mut press = |keys: &[Key]| {
            ui.frame_with(
                raw(
                    viewport,
                    true,
                    keys.iter().map(|&k| key(k, Modifiers::NONE)).collect(),
                ),
                |_, action, _| {
                    observed.push(match action {
                        Action::PlayStop => "Play",
                        Action::Stop => "Stop",
                        Action::Recording(crate::record::RecordingAction::Toggle) => "Record",
                        Action::ToggleMetronome => "Click",
                        _ => "Other",
                    });
                },
            );
        };
        press(&[Key::F4, Key::F5, Key::F6, Key::F7]);
        press(&[Key::F4, Key::F5, Key::F6, Key::F7]);
        assert_eq!(observed, ["Play", "Stop", "Record", "Click"]);
    }
}

#[test]
fn alternate_transport_shortcut_dispatches_once_in_the_focused_viewport() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "alternate_shortcuts": {
            "Metronome": {
                "modifiers": Modifiers::NONE,
                "logical_key": Key::F6,
            },
        },
    }))
    .unwrap();
    let mut clicks = 0;
    for viewport in [ROOT, clip_id(), mixer_id()] {
        let mut record = |_: &mut Desktop, action, _: &Context| {
            clicks += usize::from(matches!(action, Action::ToggleMetronome));
        };
        ui.frame_with(
            raw(viewport, true, vec![key(Key::F6, Modifiers::NONE)]),
            &mut record,
        );
        ui.frame_with(
            raw(viewport, false, vec![Event::WindowFocused(false)]),
            &mut record,
        );
    }
    assert_eq!(clicks, 3);
}

#[test]
fn alternate_typing_key_holds_the_same_note_until_both_keys_release() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "alternate_shortcuts": {
            "PianoC": egui::KeyboardShortcut::new(Modifiers::NONE, Key::R),
        },
    }))
    .unwrap();
    for button in [Key::A, Key::R] {
        ui.frame(raw(mixer_id(), true, vec![key(button, Modifiers::NONE)]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 1 << 60);
    }
    for (button, remaining) in [(Key::A, 1 << 60), (Key::R, 0)] {
        let mut release = key(button, Modifiers::NONE);
        if let Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        ui.frame(raw(mixer_id(), true, vec![release]));
        assert_eq!(ui.app.playback.keyboard_pitches(), remaining);
    }
}

#[test]
fn f0157_automation_shortcut_toggles_once_in_the_focused_viewport() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let mode = |ui: &DesktopWindows| control(&ui.root, "Automation").1.toggled();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;

    assert_eq!(mode(&ui), Some(Toggled::False));
    let arrangement = &mut ui.app.workspace.as_mut().unwrap().arrangement;
    arrangement.focus_track_headers(&ui.ctx);
    assert!(arrangement.headers_focused(&ui.ctx));
    ui.shortcut(ROOT, Key::A, chord);
    assert_eq!(mode(&ui), Some(Toggled::True));
    ui.shortcut(clip_id(), Key::A, chord);
    assert_eq!(mode(&ui), Some(Toggled::False));
    ui.control(mixer_id(), "Dock mixer", AccessAction::Focus, None);
    let dock = ui.inspect(mixer_id(), |out| control(out, "Dock mixer").0);
    ui.frame(raw(mixer_id(), true, vec![key(Key::A, chord)]));
    assert!(
        ui.root.viewport_output[&ROOT]
            .commands
            .iter()
            .all(|command| !matches!(command, egui::ViewportCommand::Focus))
    );
    ui.idle(mixer_id());
    assert_eq!(mode(&ui), Some(Toggled::True));
    ui.inspect(mixer_id(), |out| {
        assert_eq!(
            out.platform_output.accesskit_update.as_ref().unwrap().focus,
            dock
        );
    });

    ui.click(ROOT, "Automation");
    assert_eq!(mode(&ui), Some(Toggled::False));
    ui.click(clip_id(), "Synth: Open this device in a separate window");
    let device = ui
        .root
        .viewport_output
        .iter()
        .find_map(|(id, output)| {
            (output.builder.title.as_deref() == Some("Synth · Keys")).then_some(*id)
        })
        .expect("detached Synth viewport");
    ui.inspect(device, |out| {
        assert!(!control(out, "Dock device editor").1.is_disabled());
    });
    ui.shortcut(device, Key::A, chord);
    assert_eq!(mode(&ui), Some(Toggled::True));
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f0157_automation_rebinds_yield_to_editing_and_unfocused_windows() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "shortcuts": {
            "view.automation": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F4),
        },
        "alternate_shortcuts": {
            "view.automation": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F6),
        },
    }))
    .unwrap();
    let mode = |ui: &DesktopWindows| control(&ui.root, "Automation").1.toggled();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;

    for viewport in [ROOT, mixer_id(), clip_id()] {
        ui.shortcut(viewport, Key::A, chord);
        assert_eq!(mode(&ui), Some(Toggled::False));
        ui.shortcut(viewport, Key::F4, Modifiers::NONE);
        assert_eq!(mode(&ui), Some(Toggled::True));
        ui.shortcut(viewport, Key::F4, Modifiers::NONE);
        assert_eq!(mode(&ui), Some(Toggled::True));
        ui.shortcut(viewport, Key::F6, Modifiers::NONE);
        assert_eq!(mode(&ui), Some(Toggled::False));
    }

    let release = |key| Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    ui.frame(raw(
        mixer_id(),
        false,
        vec![Event::WindowFocused(false), key(Key::F4, Modifiers::NONE)],
    ));
    ui.idle(ROOT);
    assert_eq!(mode(&ui), Some(Toggled::False));

    for (viewport, control_name, text) in [
        (ROOT, "Playhead beat", "1.25"),
        (mixer_id(), "Keys gain, linear multiplier value", "1.25 ×"),
    ] {
        ui.click(viewport, control_name);
        ui.inspect(viewport, |out| {
            assert_eq!(
                out.platform_output.accesskit_update.as_ref().unwrap().focus,
                control(out, control_name).0
            );
        });
        ui.frame(raw(
            viewport,
            true,
            vec![
                Event::Text(text.into()),
                release(Key::F4),
                key(Key::F4, Modifiers::NONE),
            ],
        ));
        assert_eq!(mode(&ui), Some(Toggled::False));
        ui.shortcut(viewport, Key::Enter, Modifiers::NONE);
        assert_eq!(mode(&ui), Some(Toggled::False));
        ui.inspect(viewport, |out| {
            assert_eq!(control(out, control_name).1.numeric_value(), Some(1.25));
        });
    }

    ui.frame(raw(
        clip_id(),
        true,
        vec![
            Event::Ime(egui::ImeEvent::Preedit("あ".into())),
            release(Key::F6),
            key(Key::F6, Modifiers::NONE),
        ],
    ));
    ui.idle(clip_id());
    assert_eq!(mode(&ui), Some(Toggled::False));

    ui.app.settings.open();
    for viewport in [ROOT, mixer_id()] {
        ui.frame(raw(
            viewport,
            true,
            vec![release(Key::F6), key(Key::F6, Modifiers::NONE)],
        ));
        ui.idle(viewport);
        assert_eq!(mode(&ui), Some(Toggled::False));
    }
}

#[test]
fn f0157_palette_executes_automation_and_returns_focus() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.idle(ROOT);
    ui.control(ROOT, "Automation", AccessAction::Focus, None);
    let prior = control(&ui.root, "Automation").0;
    let focus = |ui: &DesktopWindows| {
        ui.root
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus
    };
    assert_eq!(focus(&ui), prior);
    ui.shortcut(ROOT, Key::P, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_ne!(focus(&ui), prior);
    ui.frame(raw(ROOT, true, vec![Event::Text("envelopes".into())]));
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    let label = format!(
        "Toggle automation mode   ·   View {}",
        ui.ctx
            .format_shortcut(&egui::KeyboardShortcut::new(chord, Key::A))
    );
    assert!(!control(&ui.root, &label).1.is_disabled());
    for viewport in [ROOT, mixer_id()] {
        ui.shortcut(viewport, Key::A, chord);
        assert_eq!(
            control(&ui.root, "Automation").1.toggled(),
            Some(Toggled::False)
        );
    }
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    assert_eq!(
        control(&ui.root, "Automation").1.toggled(),
        Some(Toggled::True)
    );
    assert_eq!(focus(&ui), prior);
}

#[test]
fn f0661_layout_moves_the_panel_live_in_the_detached_editor_and_persists_after_docking() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "MIDI clip");
    ui.click(ROOT, "Open clip editor");
    let notes_x = |out: &FullOutput| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Notes") && node.supports_action(AccessAction::Click))
                    .then(|| node.bounds())
                    .flatten()
            })
            .expect("Notes rail control")
            .x0
    };
    let left_in_dock = notes_x(&ui.root);
    ui.click(ROOT, "Float");
    let left_in_window = ui.inspect(clip_id(), notes_x);

    ui.app.settings.open();
    ui.idle(ROOT);
    ui.click(ROOT, "Layout");
    let text_position = |label: &str, y: Option<f32>| {
        ui.root
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text)
                    if text.galley.text() == label
                        && y.is_none_or(|expected| {
                            (text.visual_bounding_rect().center().y - expected).abs() < 6.0
                        }) =>
                {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label} in Layout"))
    };
    let y = text_position("Clip editor panel", None).y;
    let right = text_position("Right", Some(y));
    for pressed in [true, false] {
        ui.frame(raw(
            ROOT,
            true,
            vec![
                Event::PointerMoved(right),
                Event::PointerButton {
                    pos: right,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        ));
    }
    ui.idle(ROOT);
    assert!(ui.inspect(clip_id(), notes_x) > left_in_window + 400.0);
    ui.click(ROOT, "Apply");
    ui.control(clip_id(), "Dock clip editor", AccessAction::Click, None);
    ui.idle(ROOT);
    // The panel docks on Devices (MainWindow.DetailWindow.cs 91-103).
    ui.click(ROOT, "Clip");
    assert!(notes_x(&ui.root) > left_in_dock + 400.0);

    ui.click(ROOT, "Side panel");
    let mut storage = std::collections::BTreeMap::new();
    struct PreferencesStorage<'a>(&'a mut BTreeMap<String, String>);
    impl eframe::Storage for PreferencesStorage<'_> {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn flush(&mut self) {}
    }
    let mut storage = PreferencesStorage(&mut storage);
    eframe::App::save(&mut ui.app, &mut storage);
    ui.app.settings.current = crate::settings::Preferences::load(Some(&storage));
    ui.idle(ROOT);
    assert!(
        !ui.root
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Notes"))
    );
    ui.click(ROOT, "Side panel");
    assert!(notes_x(&ui.root) > left_in_dock + 400.0);
}

fn audio_window(warped: bool) -> DesktopWindows {
    const SAMPLE: &str = "samples/synthetic-panel.wav";
    let mut ui = DesktopWindows::new();
    let mut clip = serde_json::json!({"sample": SAMPLE, "startBeat": 0, "lengthFrames": 48000});
    if warped {
        clip["warpEnabled"] = serde_json::json!(1);
        clip["warpBeats"] = serde_json::json!(2);
        clip["warpMarkers"] = serde_json::json!([{"src":0,"beat":0},{"src":48000,"beat":2}]);
    }
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "bpm": 120.0,
            "tracks": [{
                "type": 0, "name": "Sample",
                "audioClips": [clip]
            }]
        }))
        .unwrap();
    ui.app.replace(document, &ui.ctx);
    let workspace = ui.app.workspace.as_mut().unwrap();
    workspace.assets = crate::song::Assets::empty(false);
    workspace.assets.waveforms.insert(
        SAMPLE.into(),
        Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.1, 0.2]; 48_000],
            },
        ))),
    );
    workspace.song = crate::song::Song::read(&workspace.session, &workspace.assets);
    workspace.arrangement.selection = Some(crate::arrangement::Selection {
        track: workspace.session.track_id(0).unwrap(),
        clip: Some(0),
    });
    ui.app.editor_visible = true;
    ui.app.settings.current.dock_placement.clip_panel = crate::editor::ClipPanelSide::Right;
    ui.idle(ROOT);
    ui
}

#[test]
fn f0661_detached_audio_uses_the_same_side_and_reversal_undo_as_the_dock() {
    let mut ui = audio_window(false);
    ui.click(ROOT, "Float");
    ui.inspect(clip_id(), |out| {
        let playback = control(out, "Playback").1.bounds().unwrap();
        let waveform = control(out, "Audio waveform split position")
            .1
            .bounds()
            .unwrap();
        assert!(playback.x0 > waveform.x1);
    });
    ui.click(clip_id(), "Playback");
    ui.click(clip_id(), "Reverse");
    let reversed = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["audioClips"][0]["reversed"]
            .as_bool()
            .unwrap_or(false)
    };
    assert!(reversed(&ui));
    ui.shortcut(clip_id(), Key::Z, Modifiers::COMMAND);
    assert!(!reversed(&ui));
}

fn piano_follow_fixture() -> DesktopWindows {
    let mut ui = DesktopWindows::new();
    let document = ndms_project::ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = serde_json::json!([{"type": 1, "name": "Keys", "midiClips": [
        {"name": "Opening", "startBeat": 12.0, "lengthBeats": 4.0,
         "notes": [{"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.8}]},
        {"name": "Ending", "startBeat": 32.0, "lengthBeats": 4.0, "notes": []}
    ]}]);
    ui.app
        .replace(document.with_manifest(manifest).unwrap(), &ui.ctx);
    ui.app.show_mixer = false;
    ui.app.show_inspector = false;
    ui.app.browser_visible = false;
    ui.app.settings.current.dock_sizes.clip = Some(300.0);
    ui.idle(ROOT);
    ui.click(ROOT, "Opening");
    ui.app.dispatch(Action::OpenClipEditor, &ui.ctx);
    ui.idle(ROOT);
    control(&ui.root, "Track mode");
    ui
}

fn piano_follow_line(output: &FullOutput) -> Option<(Rect, f32)> {
    let (_, node) = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == egui::accesskit::Role::Unknown
                && node
                    .label()
                    .is_some_and(|label| label == "Piano roll" || label.starts_with("Piano roll,"))
        })?;
    let roll = node.bounds()?;
    output.shapes.iter().find_map(|entry| {
        if let Shape::LineSegment {
            points: [top, bottom],
            stroke,
        } = &entry.shape
            && stroke.color == color(AMBER)
            && top.x == bottom.x
            && f64::from(top.y) >= roll.y0
            && (f64::from(bottom.y) - roll.y1).abs() < 0.1
        {
            Some((entry.clip_rect, top.x))
        } else {
            None
        }
    })
}

fn assert_piano_follow_centered(ui: &DesktopWindows, id: ViewportId) -> Rect {
    let (canvas, x) = ui
        .inspect(id, piano_follow_line)
        .expect("Piano Roll playhead");
    assert!(
        (x - canvas.center().x).abs() < 0.1,
        "{x} != {}",
        canvas.center().x
    );
    canvas
}

fn follow_wheel(at: egui::Pos2, delta: egui::Vec2, modifiers: Modifiers) -> Vec<Event> {
    vec![
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers,
        },
    ]
}

#[test]
fn piano_playhead_drags_seek_the_shared_transport_in_either_window_without_editing() {
    for id in [ROOT, clip_id()] {
        let mut ui = piano_follow_fixture();
        if id != ROOT {
            ui.click(ROOT, "Float");
        }
        let stamp = ui.app.workspace.as_ref().unwrap().session.stamp();
        let mut point_at = |beat| {
            ui.app.playback.beat = beat;
            ui.idle(id);
            let (canvas, x) = ui.inspect(id, piano_follow_line).unwrap();
            egui::pos2(x, canvas.top() + 24.0)
        };
        let end = point_at(14.0);
        let start = point_at(13.25);
        assert!(end.x > start.x + 5.);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        ui.frame(raw(
            id,
            true,
            vec![Event::PointerMoved(start), button(start, true)],
        ));
        let mut seeks = Vec::new();
        ui.frame_with(
            raw(id, true, vec![Event::PointerMoved(end)]),
            |app, action, ctx| {
                if let Action::Seek(beat) = &action {
                    seeks.push(*beat);
                }
                app.dispatch(action, ctx);
            },
        );
        assert_eq!(seeks, [14.0], "{id:?} from {start:?} to {end:?}");
        ui.frame(raw(id, true, vec![button(end, false)]));
        ui.idle(ROOT);
        assert_eq!(ui.app.playback.beat, 14.0, "{id:?}");
        assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert_eq!(
            control(&ui.root, "Playhead beat").1.numeric_value(),
            Some(15.0)
        );
    }
}

#[test]
fn f0120_docked_clip_follow_waits_for_a_gesture_and_retains_project_position_after_refresh() {
    let mut ui = piano_follow_fixture();
    ui.app.playback.beat = 25.0;
    ui.idle(ROOT);
    assert!(piano_follow_line(&ui.root).is_none());

    ui.app.dispatch(Action::ToggleFollowPlayhead, &ui.ctx);
    ui.idle(ROOT);
    assert_piano_follow_centered(&ui, ROOT);
    ui.app.playback.playing = true;
    ui.app.playback.beat = 112.0;
    ui.idle(ROOT);
    let canvas = assert_piano_follow_centered(&ui, ROOT);
    let stamp = ui.app.workspace.as_ref().unwrap().session.stamp();

    let pointer = canvas.center();
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    ui.frame(raw(
        ROOT,
        true,
        vec![Event::PointerMoved(pointer), button(pointer, true)],
    ));
    ui.app.playback.beat = 112.5;
    let moved = pointer + vec2(14.0, 0.0);
    ui.frame(raw(ROOT, true, vec![Event::PointerMoved(moved)]));
    let (_, x) = piano_follow_line(&ui.root).unwrap();
    assert!((x - canvas.center().x).abs() > 10.0);
    ui.frame(raw(ROOT, true, vec![button(moved, false)]));
    ui.idle(ROOT);
    assert_piano_follow_centered(&ui, ROOT);

    ui.frame(raw(
        ROOT,
        true,
        follow_wheel(pointer, vec2(0.0, 72.0), Modifiers::SHIFT),
    ));
    let first = ui.app.workspace.as_ref().unwrap().arrangement.first_beat;
    assert!(
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .follow_suspended()
    );
    ui.app.playback.beat = 113.0;
    ui.idle(ROOT);
    assert_eq!(
        ui.app.workspace.as_ref().unwrap().arrangement.first_beat,
        first
    );
    ui.shortcut(ROOT, Key::P, Modifiers::NONE);
    assert_piano_follow_centered(&ui, ROOT);
    assert!(
        !ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .follow_suspended()
    );
    let ruler = control(&ui.root, "Seek using time ruler")
        .1
        .bounds()
        .unwrap();
    let ruler_pointer = pos2(
        ((ruler.x0 + ruler.x1) / 2.0) as f32,
        ((ruler.y0 + ruler.y1) / 2.0) as f32,
    );
    ui.frame(raw(
        ROOT,
        true,
        follow_wheel(ruler_pointer, vec2(-72.0, 0.0), Modifiers::NONE),
    ));
    assert!(
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .follow_suspended()
    );
    ui.app.playback.beat = 113.5;
    ui.idle(ROOT);
    assert!((piano_follow_line(&ui.root).unwrap().1 - canvas.center().x).abs() > 10.0);
    ui.click(ROOT, "Follow paused");
    assert_piano_follow_centered(&ui, ROOT);
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);

    ui.app.playback.playing = false;
    ui.idle(ROOT);
    let before = piano_follow_line(&ui.root).unwrap().1;
    let workspace = ui.app.workspace.as_ref().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    let clip =
        crate::arrangement::clip_id(&workspace.session, &workspace.song.tracks[0], 0).unwrap();
    ui.app.dispatch(
        Action::Commands(vec![Command::MoveClip {
            clip,
            track,
            start_beat: 11.0,
        }]),
        &ui.ctx,
    );
    ui.idle(ROOT);
    assert!((piano_follow_line(&ui.root).unwrap().1 - before).abs() < 0.1);
    assert_eq!(ui.app.playback.beat, 113.5);
    assert_eq!(ui.app.workspace.as_ref().unwrap().song.end_beat, 36.0);
}

#[test]
fn f0120_detached_track_follow_suspends_and_reveals_in_both_viewports() {
    let mut ui = piano_follow_fixture();
    ui.click(ROOT, "Track mode");
    ui.click(ROOT, "Float");
    ui.app.dispatch(Action::ToggleFollowPlayhead, &ui.ctx);
    ui.app.playback.playing = true;
    ui.app.playback.beat = 96.0;
    ui.idle(clip_id());
    let canvas = assert_piano_follow_centered(&ui, clip_id());

    ui.frame(raw(
        clip_id(),
        true,
        follow_wheel(canvas.center(), vec2(0.0, 45.0), Modifiers::NONE),
    ));
    assert!(
        !ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .follow_suspended()
    );
    ui.frame(raw(
        clip_id(),
        true,
        follow_wheel(canvas.center(), vec2(45.0, 0.0), Modifiers::NONE),
    ));
    assert!(
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .follow_suspended()
    );
    let paused = ui.inspect(clip_id(), |out| piano_follow_line(out).unwrap().1);
    assert!((paused - canvas.center().x - 45.0).abs() < 0.1);
    ui.app.playback.playing = false;
    ui.idle(clip_id());
    assert_eq!(
        ui.inspect(clip_id(), |out| piano_follow_line(out).unwrap().1),
        paused
    );
    ui.shortcut(clip_id(), Key::P, Modifiers::NONE);
    assert_piano_follow_centered(&ui, clip_id());
    assert!(
        !ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .follow_suspended()
    );

    ui.app.playback.playing = true;
    ui.app.playback.beat = 180.0;
    ui.idle(clip_id());
    assert_piano_follow_centered(&ui, clip_id());
    ui.app.playback.playing = false;
    ui.idle(clip_id());
    assert_piano_follow_centered(&ui, clip_id());
    assert_eq!(ui.app.playback.beat, 180.0);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

fn enter_released() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn palette_chord() -> Vec<Event> {
    let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
    vec![
        Event::Key {
            key: Key::P,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        },
        key(Key::P, modifiers),
    ]
}

fn palette_drawn(ui: &DesktopWindows, viewport: ViewportId) -> bool {
    ui.inspect(viewport, |output| {
        text_is_painted(output, "Command palette")
    })
}

#[test]
fn f1880_detached_modular_forwards_palette_to_main_with_its_canvas_context() {
    let mut ui = DesktopWindows::new();
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Track diagram");
    ui.click(ROOT, "Open Modular window");
    let modular = *ui.children.borrow().output.keys().next().unwrap();

    ui.frame(raw(modular, false, palette_chord()));
    assert!(!palette_drawn(&ui, ROOT));
    for phase in [
        egui::ImeEvent::Preedit("あ".into()),
        egui::ImeEvent::Commit("あ".into()),
    ] {
        let mut events = vec![Event::Ime(phase)];
        events.extend(palette_chord());
        ui.frame(raw(modular, true, events));
        assert!(!palette_drawn(&ui, ROOT));
    }

    let point = pos2(650.0, 400.0);
    let mut events = vec![Event::PointerMoved(point)];
    events.extend(palette_chord());
    ui.frame(raw(modular, true, events));
    assert!(
        ui.root.viewport_output[&ROOT]
            .commands
            .contains(&egui::ViewportCommand::Focus)
    );
    ui.idle(ROOT);
    assert!(palette_drawn(&ui, ROOT));
    assert!(!palette_drawn(&ui, modular));
    ui.frame(raw(ROOT, true, vec![Event::Text("~lfo".into())]));
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);

    ui.idle(ROOT);
    let bounds = ui.inspect(modular, |output| {
        control(output, "LFO 0").1.bounds().unwrap()
    });
    assert!(
        ((bounds.x0 + bounds.x1) * 0.5 - f64::from(point.x)).abs() < 2.0,
        "{bounds:?}"
    );
    assert!(
        (bounds.y0 + 60.0 - f64::from(point.y)).abs() < 2.0,
        "{bounds:?}"
    );
    let track = &ui
        .app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0];
    assert_eq!(
        track["modulators"],
        serde_json::json!([{"id": 0, "kind": 0}])
    );
    assert!(track["cvLinks"].is_null());
    ui.click(ROOT, "Undo palette insertion");
    assert!(
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["modulators"]
            .is_null()
    );
}

#[test]
fn f1880_scope_only_forwards_palette_when_opened_from_the_main_window() {
    for docked in [true, false] {
        let mut ui = DesktopWindows::new();
        let track = ui.app.workspace.as_ref().unwrap().selected_track().unwrap();
        ui.app.edit(&ui.ctx, |session| {
            session.add_modulator(session.stamp(), track, 6)?;
            Ok(session.stamp())
        });
        ui.app.view = View::Modular;
        ui.idle(ROOT);
        ui.click(ROOT, "Track diagram");
        let source = if docked {
            ROOT
        } else {
            ui.click(ROOT, "Open Modular window");
            *ui.children.borrow().output.keys().next().unwrap()
        };
        ui.click(source, "Scope 0 · Scope settings");
        ui.click(source, "Open Scope window");
        let scope = *ui
            .children
            .borrow()
            .output
            .keys()
            .find(|id| **id != source)
            .unwrap();
        ui.frame(raw(scope, true, palette_chord()));
        assert_eq!(
            ui.root.viewport_output[&ROOT]
                .commands
                .contains(&egui::ViewportCommand::Focus),
            docked
        );
        ui.idle(ROOT);
        assert_eq!(palette_drawn(&ui, ROOT), docked);
        assert!(!palette_drawn(&ui, scope));
        if docked {
            ui.frame(raw(ROOT, true, vec![Event::Text("~macro".into())]));
            control(&ui.root, "Macro   ·   Modular");
            ui.shortcut(ROOT, Key::Escape, Modifiers::NONE);
            assert!(!palette_drawn(&ui, ROOT));
        }
    }
}

#[test]
fn f1880_detached_palette_draws_and_dispatches_once_in_its_source_window() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    for (source, other, control_name) in [
        (mixer_id(), clip_id(), "Dock mixer"),
        (clip_id(), mixer_id(), "Dock clip editor"),
    ] {
        ui.control(source, control_name, AccessAction::Focus, None);
        let prior_focus = ui.inspect(source, |output| control(output, control_name).0);
        ui.frame(raw(source, true, palette_chord()));
        ui.idle(source);
        assert!(palette_drawn(&ui, source));
        assert!(!palette_drawn(&ui, other));
        assert!(!palette_drawn(&ui, ROOT));

        ui.frame(raw(
            source,
            true,
            vec![key(Key::P, Modifiers::COMMAND | Modifiers::SHIFT)],
        ));
        assert!(palette_drawn(&ui, source));
        ui.frame(raw(source, true, vec![Event::Text("envelopes".into())]));
        let before = control(&ui.root, "Automation").1.toggled();
        let mut toggles = 0;
        ui.frame_with(
            raw(source, true, vec![key(Key::Enter, Modifiers::NONE)]),
            |app, action, ctx| {
                toggles += usize::from(matches!(action, Action::RunPaletteCommand(crate::settings::Shortcut::AutomationMode, _, host) if host == source));
                app.dispatch(action, ctx);
            },
        );
        ui.idle(source);
        assert_eq!(toggles, 1);
        assert_ne!(control(&ui.root, "Automation").1.toggled(), before);
        assert!(!palette_drawn(&ui, source));
        ui.inspect(source, |output| {
            assert_eq!(
                output
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .unwrap()
                    .focus,
                prior_focus
            );
        });
    }
    assert_eq!(
        control(&ui.root, "Automation").1.toggled(),
        Some(Toggled::False)
    );
}

#[test]
fn f1880_detached_palette_track_activation_uses_the_focused_window() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.app.dispatch(
        Action::Commands(vec![Command::CreateTrack {
            kind: ndms_session::TrackKind::Audio,
            name: "Other".into(),
        }]),
        &ui.ctx,
    );
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let keys = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    for source in [mixer_id(), clip_id()] {
        ui.app.dispatch(Action::SelectTrack(keys), &ui.ctx);
        ui.frame(raw(source, true, palette_chord()));
        ui.idle(source);
        assert!(palette_drawn(&ui, source));

        ui.frame(raw(source, true, vec![Event::Text("@other".into())]));
        ui.shortcut(source, Key::Enter, Modifiers::NONE);
        assert!(!palette_drawn(&ui, source));
        assert_eq!(
            ui.app.workspace.as_ref().unwrap().selected_track(),
            Some(other)
        );
    }
}

#[test]
fn f1880_detached_detail_palette_replaces_focused_device_and_undoes_in_that_window() {
    use ndms_session::DeviceKind;

    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let track = ui.app.workspace.as_ref().unwrap().selected_track().unwrap();
    ui.app.dispatch(
        Action::Commands(vec![Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 4,
            index: 0,
        }]),
        &ui.ctx,
    );
    let clip = clip_id();
    ui.idle(clip);
    ui.click(clip, "Utility");
    ui.inspect(clip, |output| {
        assert_eq!(
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus,
            control(output, "Utility").0,
        );
    });
    ui.frame(raw(clip, true, palette_chord()));
    ui.idle(clip);
    ui.frame(raw(clip, true, vec![Event::Text("+compressor".into())]));
    ui.inspect(clip, |output| {
        let nodes = &output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let destinations: Vec<_> = nodes
            .iter()
            .filter_map(|(_, node)| node.label().or(node.value()))
            .filter(|label| label.starts_with('→'))
            .collect();
        assert!(
            destinations.contains(&"→ Keys · after Utility"),
            "{destinations:?}"
        );
    });
    ui.shortcut(clip, Key::Enter, Modifiers::ALT);

    let devices = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|device| device["builtinKind"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(devices(&ui), [1, 0]);
    assert!(!palette_drawn(&ui, clip));
    ui.click(clip, "Undo palette insertion");
    assert_eq!(devices(&ui), [4, 0]);
}

#[test]
fn f1880_detached_palette_yields_to_ime_and_settings_and_closes_with_its_window() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let mixer = mixer_id();
    ui.click(mixer, "Keys gain, linear multiplier value");
    ui.frame(raw(mixer, true, palette_chord()));
    ui.idle(mixer);
    assert!(palette_drawn(&ui, mixer));
    ui.frame(raw(mixer, true, palette_chord()));
    ui.idle(mixer);
    assert!(!palette_drawn(&ui, mixer));

    for ime in [
        egui::ImeEvent::Preedit("あ".into()),
        egui::ImeEvent::Commit("あ".into()),
    ] {
        let mut events = vec![Event::Ime(ime)];
        events.extend(palette_chord());
        ui.frame(raw(mixer, true, events));
        assert!(!palette_drawn(&ui, mixer));
    }
    let mut events = vec![Event::WindowFocused(false)];
    events.extend(palette_chord());
    ui.frame(raw(mixer, true, events));
    assert!(!palette_drawn(&ui, mixer));

    ui.frame(raw(mixer, true, palette_chord()));
    ui.idle(mixer);
    assert!(palette_drawn(&ui, mixer));
    let mut close = raw(mixer, true, palette_chord());
    close
        .viewports
        .get_mut(&mixer)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    ui.frame(close);
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&mixer));
    assert!(!palette_drawn(&ui, ROOT));

    ui.app.settings.open();
    ui.frame(raw(clip_id(), true, palette_chord()));
    assert!(!palette_drawn(&ui, clip_id()));
}

#[test]
fn f1880_detached_palette_commands_require_the_source_window_to_stay_focused() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let mixer = mixer_id();
    let metronome = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["metronomeOn"]
            .as_bool()
            .unwrap_or(false)
    };

    ui.frame(raw(mixer, true, palette_chord()));
    ui.idle(mixer);
    ui.frame(raw(mixer, true, vec![Event::Text(">metronome".into())]));
    ui.shortcut(mixer, Key::Enter, Modifiers::NONE);
    assert!(metronome(&ui));
    assert!(!palette_drawn(&ui, mixer));

    ui.frame(raw(
        mixer,
        true,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    ));
    ui.frame(raw(mixer, true, palette_chord()));
    ui.idle(mixer);
    ui.frame(raw(mixer, true, vec![Event::Text(">metronome".into())]));
    let mut queued = Vec::new();
    ui.frame_with(
        raw(mixer, true, vec![key(Key::Enter, Modifiers::NONE)]),
        |_, action, _| queued.push(action),
    );
    assert_eq!(queued.len(), 1);
    ui.idle(ROOT);
    for action in queued {
        ui.app.dispatch(action, &ui.ctx);
    }
    assert!(metronome(&ui));
}

#[test]
fn f1880_detached_palette_settings_focus_the_main_window() {
    for query in [
        ">settings audio",
        ">hotkeys",
        ">settings graphics",
        ">settings updates",
    ] {
        let mut ui = DesktopWindows::new();
        ui.open_clip_and_mixer();
        let mixer = mixer_id();
        ui.frame(raw(mixer, true, palette_chord()));
        ui.idle(mixer);
        ui.frame(raw(mixer, true, vec![Event::Text(query.into())]));
        ui.frame(raw(mixer, true, vec![key(Key::Enter, Modifiers::NONE)]));
        assert!(ui.app.settings.is_open(), "{query}");
        assert!(
            ui.root.viewport_output[&ROOT]
                .commands
                .contains(&egui::ViewportCommand::Focus),
            "{query}"
        );
    }
}

#[test]
fn f1880_show_modular_focuses_the_detached_canvas_when_it_returns() {
    let mut ui = DesktopWindows::new();
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Track diagram");
    ui.click(ROOT, "Open Modular window");
    let modular = *ui.children.borrow().output.keys().next().unwrap();
    ui.click(ROOT, "Arrangement");
    assert!(!ui.root.viewport_output.contains_key(&modular));

    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.frame(raw(ROOT, true, vec![Event::Text(">show modular".into())]));
    ui.frame(raw(ROOT, true, vec![key(Key::Enter, Modifiers::NONE)]));
    ui.idle(ROOT);
    assert!(
        ui.root.viewport_output[&modular]
            .commands
            .contains(&egui::ViewportCommand::Focus)
    );
    ui.idle(ROOT);
    assert!(
        !ui.root.viewport_output[&modular]
            .commands
            .contains(&egui::ViewportCommand::Focus)
    );
}

#[test]
fn f1880_device_popout_hosts_palette_and_undo_on_the_original_track() {
    let mut ui = DesktopWindows::new();
    ui.app.dispatch(
        Action::Commands(vec![Command::CreateTrack {
            kind: ndms_session::TrackKind::Audio,
            name: "Other".into(),
        }]),
        &ui.ctx,
    );
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    ui.app.dispatch(Action::SelectTrack(track), &ui.ctx);
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();

    ui.app.dispatch(Action::SelectTrack(other), &ui.ctx);
    ui.idle(ROOT);
    ui.control(device, "Dock device editor", AccessAction::Focus, None);
    let focus = |ui: &DesktopWindows| {
        ui.inspect(device, |output| {
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus
        })
    };
    let previous_focus = focus(&ui);

    let mut composing = vec![Event::Ime(egui::ImeEvent::Preedit("あ".into()))];
    composing.extend(palette_chord());
    ui.frame(raw(device, true, composing));
    assert!(!palette_drawn(&ui, device));
    let mut committing = vec![Event::Ime(egui::ImeEvent::Commit("あ".into()))];
    committing.extend(palette_chord());
    ui.frame(raw(device, true, committing));
    assert!(!palette_drawn(&ui, device));

    ui.frame(raw(device, true, palette_chord()));
    assert!(
        !ui.root.viewport_output[&ROOT]
            .commands
            .contains(&egui::ViewportCommand::Focus)
    );
    ui.idle(device); // The new viewport measures the modal before painting it.
    ui.idle(device);
    assert!(!palette_drawn(&ui, ROOT));
    assert!(palette_drawn(&ui, device));
    ui.shortcut(device, Key::Escape, Modifiers::NONE);
    assert!(!palette_drawn(&ui, device));
    assert_eq!(focus(&ui), previous_focus);

    ui.app.view = View::Modular;
    ui.app.devices_detail_visible = false;
    ui.app.editor_visible = false;
    ui.idle(ROOT);
    assert!(!text_is_painted(&ui.root, "Close dock"));
    ui.frame(raw(device, true, palette_chord()));
    ui.idle(device);
    ui.frame(raw(device, true, vec![Event::Text("+compressor".into())]));
    ui.shortcut(device, Key::Enter, Modifiers::NONE);
    let devices = |ui: &DesktopWindows| {
        let workspace = ui.app.workspace.as_ref().unwrap();
        let tracks = &workspace.session.document().manifest()["tracks"];
        [track, other].map(|id| {
            tracks[workspace.session.track_index(id).unwrap()]["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|device| device["builtinKind"].as_i64().unwrap())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(devices(&ui), [vec![0, 1], vec![]]);
    assert!(!palette_drawn(&ui, device));
    assert!(text_is_painted(&ui.root, "Close dock"));
    ui.idle(device);
    ui.click(device, "Undo palette insertion");
    assert_eq!(devices(&ui), [vec![0], vec![]]);
    ui.shortcut(device, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(devices(&ui), [vec![0, 1], vec![]]);
    ui.shortcut(device, Key::Z, Modifiers::COMMAND);
    assert_eq!(devices(&ui), [vec![0], vec![]]);

    ui.frame(raw(device, true, palette_chord()));
    ui.idle(device);
    assert!(palette_drawn(&ui, device));
    ui.app.dispatch(
        Action::Commands(vec![Command::DeleteTrack { track }]),
        &ui.ctx,
    );
    ui.frame(raw(ROOT, true, vec![Event::Text("+compressor".into())]));
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    assert!(!palette_drawn(&ui, ROOT));
    assert!(!ui.root.viewport_output.contains_key(&device));
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(palette_drawn(&ui, ROOT));
    let workspace = ui.app.workspace.as_ref().unwrap();
    assert!(workspace.session.track_index(track).is_none());
    let remaining = workspace.session.track_index(other).unwrap();
    assert!(
        workspace.session.document().manifest()["tracks"][remaining]["devices"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
}

#[test]
fn f1880_device_palette_closes_with_its_host_and_never_processes_the_close_key() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    ui.frame(raw(device, true, palette_chord()));
    ui.idle(device);
    ui.frame(raw(device, true, vec![Event::Text("+compressor".into())]));
    assert!(palette_drawn(&ui, device));
    let before = ui.app.workspace.as_ref().unwrap().session.stamp();
    let mut close = raw(device, true, vec![key(Key::Enter, Modifiers::NONE)]);
    close
        .viewports
        .get_mut(&device)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    ui.frame(close);
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&device));
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), before);
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(palette_drawn(&ui, ROOT));
}

#[test]
fn f1880_settings_palette_preserves_the_draft_and_only_navigates_settings() {
    let mut ui = DesktopWindows::new();
    ui.app.settings.open_audio();
    ui.idle(ROOT);
    ui.idle(ROOT);
    let stream = "Stream arrangement WAVs from disk";
    let saved = ui.app.settings.current.stream_wav;
    ui.click(ROOT, stream);
    assert_eq!(ui.app.settings.preview().stream_wav, !saved);
    ui.control(ROOT, stream, AccessAction::Focus, None);
    let previous = control(&ui.root, stream).0;
    let stamp = ui.app.workspace.as_ref().unwrap().session.stamp();

    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(palette_drawn(&ui, ROOT));
    ui.frame(raw(ROOT, true, vec![Event::Text("+compressor".into())]));
    assert!(text_is_painted(&ui.root, "No matching results"));
    ui.frame(raw(
        ROOT,
        true,
        vec![key(Key::Enter, Modifiers::NONE), enter_released()],
    ));
    assert!(palette_drawn(&ui, ROOT));
    ui.shortcut(ROOT, Key::Escape, Modifiers::NONE);
    ui.idle(ROOT);
    assert!(!palette_drawn(&ui, ROOT));
    assert!(ui.app.settings.is_open());
    assert_eq!(
        ui.root
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        previous
    );

    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.frame(raw(ROOT, true, vec![Event::Text(">hotkeys".into())]));
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    assert!(ui.app.settings.showing_shortcuts());
    assert_eq!(ui.app.settings.preview().stream_wav, !saved);
    assert_eq!(ui.app.settings.current.stream_wav, saved);
    ui.shortcut(ROOT, Key::Escape, Modifiers::NONE);
    assert!(!ui.app.settings.is_open());
    assert_eq!(ui.app.settings.preview().stream_wav, saved);
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn f1880_settings_chord_respects_shortcut_capture_and_restores_text_focus() {
    let mut ui = DesktopWindows::new();
    ui.app.settings.open_shortcuts();
    ui.idle(ROOT);
    ui.idle(ROOT);
    let chord = ui
        .ctx
        .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::O));
    ui.click(ROOT, &format!("Open project… · Primary shortcut · {chord}"));
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(!palette_drawn(&ui, ROOT));
    ui.shortcut(ROOT, Key::Escape, Modifiers::NONE);
    assert!(ui.app.settings.showing_shortcuts());

    let filter = "Filter names or keys";
    ui.control(ROOT, filter, AccessAction::Focus, None);
    let previous = control(&ui.root, filter).0;
    ui.frame(raw(ROOT, true, vec![Event::Text("open".into())]));
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(palette_drawn(&ui, ROOT));
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(!palette_drawn(&ui, ROOT));
    assert_eq!(
        ui.root
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        previous
    );
    ui.frame(raw(ROOT, true, vec![Event::Text(" project".into())]));
    assert_eq!(control(&ui.root, filter).1.value(), Some("open project"));
}

#[test]
fn f1880_device_ime_commit_never_applies_or_dismisses_the_pending_result() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    ui.frame(raw(device, true, palette_chord()));
    ui.idle(device);
    ui.idle(device);
    let before = ui.app.workspace.as_ref().unwrap().session.stamp();
    ui.frame(raw(
        device,
        true,
        vec![
            Event::Ime(egui::ImeEvent::Enabled),
            Event::Ime(egui::ImeEvent::Preedit("+comp".into())),
        ],
    ));
    ui.shortcut(device, Key::Escape, Modifiers::NONE);
    assert!(palette_drawn(&ui, device));
    ui.frame(raw(
        device,
        true,
        vec![
            Event::Ime(egui::ImeEvent::Commit("+compressor".into())),
            key(Key::Enter, Modifiers::NONE),
            enter_released(),
        ],
    ));
    ui.idle(device);
    assert!(palette_drawn(&ui, device));
    assert!(ui.inspect(device, |output| text_is_painted(output, "+compressor")));
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), before);
    ui.shortcut(device, Key::Enter, Modifiers::NONE);
    assert_ne!(ui.app.workspace.as_ref().unwrap().session.stamp(), before);
    assert!(!palette_drawn(&ui, device));
}

#[test]
fn f1916_palette_paints_the_skin_in_the_device_window_and_reverts_live() {
    use egui::Color32;
    let mut ui = DesktopWindows::new();
    ui.ctx.style_mut(|style| style.animation_time = 0.0);
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    let mut draft = templates().studio.data().clone();
    for (name, value) in [
        ("Seam", "#82335A"),
        ("GraphBorder", "#009DAD"),
        ("TextSecondary", "#E5EAE0"),
        ("TextFaint", "#96949D"),
        ("TextStrong", "#DBEADA"),
        ("TextDisabled", "#848589"),
        ("DangerBright", "#FFA199"),
        ("Rule", "#575A63"),
        ("Accent", "#52DDB2"),
        ("SurfaceHover", "#364050"),
    ] {
        draft["colors"][name] = serde_json::json!(value);
    }
    let trial = ndms_mcp::ThemeDraft::parse(&draft.to_string()).unwrap();
    assert!(ui.app.settings.try_mcp_theme(&ui.ctx, &trial));
    ui.frame(raw(device, true, palette_chord()));
    // An empty query only lists the five suggested effects; list all devices so the scroll thumb paints.
    ui.frame(raw(device, true, vec![Event::Text("+".into())]));
    ui.idle(device);
    ui.idle(device);
    fn has_color(shape: &Shape, color: Color32) -> bool {
        match shape {
            Shape::Vec(shapes) => shapes.iter().any(|part| has_color(part, color)),
            Shape::Rect(rect) => rect.fill == color || rect.stroke.color == color,
            Shape::LineSegment { stroke, .. } => stroke.color == color,
            _ => false,
        }
    }
    let painted = |ui: &DesktopWindows, color| {
        ui.inspect(device, |output| {
            output.shapes.iter().any(|s| has_color(&s.shape, color))
        })
    };
    let accent = Color32::from_rgb(0x52, 0xDD, 0xB2);
    assert_eq!(
        ui.ctx.style().visuals.text_cursor.stroke,
        Stroke::new(1.0, accent)
    );
    let colors = [
        accent,
        Color32::from_rgb(0x82, 0x33, 0x5A),
        Color32::from_rgb(0x00, 0x9D, 0xAD),
        Color32::from_rgb(0x57, 0x5A, 0x63),
        Color32::from_rgb(0x36, 0x40, 0x50),
    ];
    for color in colors {
        assert!(painted(&ui, color), "missing {color:?}");
    }
    ui.app.settings.revert_mcp_theme();
    ui.idle(device);
    assert!(palette_drawn(&ui, device));
    for color in colors {
        assert!(!painted(&ui, color), "retained {color:?}");
    }
}

#[test]
fn f1880_device_search_filters_retain_text_and_cancel_on_the_backdrop() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    let snapshot = ui.app.workspace.as_ref().unwrap().session.stamp();
    ui.frame(raw(device, true, palette_chord()));
    ui.frame(raw(device, true, vec![Event::Text("Vo".into())]));
    ui.idle(device);
    ui.click(device, "+ Devices");
    ui.frame(raw(device, true, vec![Event::Text("lt".into())]));
    let sees =
        |ui: &DesktopWindows, label| ui.inspect(device, |output| text_is_painted(output, label));
    assert!(sees(&ui, "+Volt"));
    assert!(sees(&ui, "→ Keys · replace Synth"));
    ui.shortcut(device, Key::Tab, Modifiers::SHIFT);
    assert!(sees(&ui, "@Volt"));
    ui.click(device, "All");
    assert!(sees(&ui, "Volt"));
    let pos = egui::pos2(4.0, 4.0);
    for pressed in [true, false] {
        ui.frame(raw(
            device,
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
    ui.idle(device);
    assert!(!palette_drawn(&ui, device));
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), snapshot);
}

#[test]
fn f1880_empty_device_palette_suggests_chain_effects_after_recent_items() {
    use crate::palette::UsageKey;
    use ndms_session::DeviceKind;
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    let effects = |ui: &DesktopWindows| {
        ui.inspect(device, |output| {
            output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(text) => text
                        .galley
                        .text()
                        .strip_suffix("   ·   Audio effect")
                        .map(str::to_owned),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    ui.frame(raw(device, true, palette_chord()));
    ui.idle(device);
    ui.idle(device);
    let initial = effects(&ui);
    assert_eq!(initial.len(), 5, "{initial:?}");
    assert_eq!(&initial[..2], ["Compressor", "EQ-8"]);
    ui.shortcut(device, Key::Escape, Modifiers::NONE);
    ui.app
        .palette_usage
        .record(UsageKey::Builtin(DeviceKind::Audio, 0), true);
    ui.frame(raw(device, true, palette_chord()));
    ui.idle(device);
    assert!(ui.inspect(device, |output| text_is_painted(output, "Recent")));
    let recent = effects(&ui);
    assert_eq!(recent.len(), 5);
    assert_eq!(&recent[..2], ["EQ-8", "Compressor"]);
    // Closing a child from the workspace must not leave an unreachable palette.
    ui.app.device_editor.close_windows();
    ui.idle(ROOT);
    assert!(ui.app.palette.is_none());
    assert!(ui.app.palette_return_focus.is_none());
}

#[test]
fn f1880_reopening_after_a_single_hit_shows_every_settings_page_without_scrolling() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.frame(raw(ROOT, true, vec![Event::Text(">settings audio".into())]));
    ui.idle(ROOT);
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    assert!(ui.app.settings.is_open());
    ui.frame(raw(ROOT, true, palette_chord()));
    ui.idle(ROOT);
    ui.idle(ROOT);
    let pages = ui
        .root
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(text)
                if text.galley.text().starts_with("Settings: ")
                    && text.galley.text().ends_with("   ·   Settings")
                    && s.clip_rect.contains_rect(text.visual_bounding_rect()) =>
            {
                Some(text.galley.text())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    // Assistant and Connections are pages of their own (PreferencesWindow.cs 86 and 104).
    assert_eq!(pages.len(), 17, "{pages:?}");
    for title in [
        "Audio",
        "Assistant",
        "Language",
        "Shortcuts",
        "Plug-ins",
        "Connections",
        "Updates",
    ] {
        let label = format!("Settings: {title}   ·   Settings");
        assert!(pages.contains(&label.as_str()), "{pages:?}");
    }
}

#[test]
fn f2003_child_window_rejoins_from_its_own_key_after_composition_ends() {
    let mut ui = DesktopWindows::new();
    let mods = Modifiers::COMMAND;
    let mut prefs = serde_json::to_value(&ui.app.settings.current).unwrap();
    prefs["alternate_shortcuts"]["view.popOutDetail"] =
        serde_json::json!(egui::KeyboardShortcut::new(mods, Key::F9));
    ui.app.settings.current = serde_json::from_value(prefs).unwrap();
    ui.open_clip_and_mixer();
    let before = ui.app.workspace.as_ref().unwrap().session.stamp();
    for phase in [
        egui::ImeEvent::Preedit("あ".into()),
        egui::ImeEvent::Commit("あ".into()),
    ] {
        ui.frame(raw(
            clip_id(),
            true,
            vec![
                Event::Ime(phase),
                key(Key::F9, mods),
                Event::Key {
                    key: Key::F9,
                    physical_key: Some(Key::F9),
                    pressed: false,
                    modifiers: mods,
                    repeat: false,
                },
            ],
        ));
        assert!(ui.app.workspace.as_ref().unwrap().editor.is_floating());
    }
    ui.idle(clip_id());
    ui.frame(raw(clip_id(), true, vec![key(Key::F9, mods)]));
    ui.idle(ROOT);
    let ws = ui.app.workspace.as_ref().unwrap();
    assert!(!ws.editor.is_floating());
    assert!(ui.root.viewport_output.contains_key(&mixer_id()));
    assert!(!ui.root.viewport_output.contains_key(&clip_id()));
    assert_eq!(ws.session.stamp(), before);
}

/// MainWindow.Recovery.cs 212-216, MainWindow.Menu.cs 27, WhatsNewWindow.cs 30-32 and 79.
#[test]
fn f1958_help_opens_in_a_window_and_leaves_the_song_usable() {
    let mut ui = DesktopWindows::new();
    let help = ViewportId::from_hash_of("help-window");
    ui.idle(ROOT);
    assert!(ui.app.settings.current.last_seen_version.is_none());
    let open = |ui: &mut DesktopWindows, about| {
        let dialog = crate::workspace_ui::help::Dialog::from_command(about);
        ui.app.dispatch(Action::OpenHelp(dialog), &ui.ctx.clone());
        ui.idle(ROOT);
        ui.idle(ROOT);
    };
    open(&mut ui, false);
    assert!(ui.app.modal.is_none());
    let window = &ui.root.viewport_output[&help];
    assert_eq!(window.builder.inner_size, Some(vec2(460.0, 556.0)));
    assert_eq!(window.builder.resizable, Some(false));
    ui.inspect(help, |output| {
        control(output, "Close");
    });
    assert_eq!(
        ui.app.settings.current.last_seen_version.as_deref(),
        Some(crate::workspace_ui::help::VERSION),
        "the notes count as read at once"
    );

    // The song can be edited and its shortcuts work while the notes stay open.
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    session
        .apply_manual(before, &[Command::SetVolume { track, value: 0.25 }])
        .unwrap();
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    let session = &ui.app.workspace.as_ref().unwrap().session;
    assert!(session.can_redo(), "Undo reached the song");
    assert!(ui.root.viewport_output.contains_key(&help));

    // About takes the same window, and Escape there closes only it.
    open(&mut ui, true);
    let window = &ui.root.viewport_output[&help];
    assert_eq!(window.builder.inner_size.unwrap().x, 508.0);
    ui.inspect(help, |output| {
        control(output, "Copy versions");
    });
    ui.frame(raw(help, true, vec![key(Key::Escape, Modifiers::NONE)]));
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&help));
    assert!(ui.app.workspace.is_some());

    // The start screen keeps the notes over it.
    ui.app.show_welcome = true;
    open(&mut ui, false);
    assert!(matches!(ui.app.modal, Some(crate::Modal::Help(_))));
    assert!(!ui.root.viewport_output.contains_key(&help));
}

#[test]
fn f2024_guide_outlines_detached_windows_and_escape_there_ends_only_the_guide() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.app.dispatch(Action::OpenAssistant, &ui.ctx);
    ui.idle(ROOT);
    let before = ui.app.workspace.as_ref().unwrap().session.stamp();
    let outlined = |ui: &DesktopWindows, id| {
        ui.inspect(id, |out| {
            crate::connections::assistant_manual::outlines(&out.shapes)
        })
        .iter()
        .any(|r| r.width() > 300. && r.height() > 200.)
    };
    for (topic, id, other) in [
        (
            "nota-manual:en/editing/piano-roll#clip-boundaries",
            clip_id(),
            mixer_id(),
        ),
        (
            "nota-manual:en/views/mixer#compact-strips",
            mixer_id(),
            clip_id(),
        ),
    ] {
        let action = ui.app.assistant.start_manual_topic(topic);
        ui.app.dispatch(Action::Assistant(action), &ui.ctx);
        ui.idle(ROOT);
        assert!(
            ui.root.viewport_output[&id]
                .commands
                .contains(&egui::ViewportCommand::Focus),
            "{topic} did not bring its window forward"
        );
        assert!(outlined(&ui, id), "{topic}");
        assert!(!outlined(&ui, other) && !outlined(&ui, ROOT), "{topic}");
        ui.frame(raw(id, true, vec![key(Key::Escape, Modifiers::NONE)]));
        ui.idle(id);
        assert!(ui.app.assistant.manual_anchor().is_none());
        assert!(!outlined(&ui, id));
        assert!(ui.root.viewport_output.contains_key(&mixer_id()));
        assert!(ui.root.viewport_output.contains_key(&clip_id()));
    }
    let ws = ui.app.workspace.as_ref().unwrap();
    assert!(ws.editor.is_floating());
    assert_eq!(ws.session.stamp(), before);
    ui.frame(raw(
        mixer_id(),
        true,
        vec![key(Key::Escape, Modifiers::NONE)],
    ));
    ui.idle(ROOT);
    assert!(!ui.root.viewport_output.contains_key(&mixer_id()));
}

#[test]
fn f0383_floating_strips_refit_on_folds_and_share_the_arrangement() {
    let mut ui = DesktopWindows::new();
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39, "tracks": [
                {"name":"One","type":0,"groupId":1},
                {"name":"Kit","type":3},
                {"name":"Two","type":0,"groupId":1},
                {"name":"Three","type":0,"groupId":1},
                {"name":"Room","type":2,"returnIndex":0}
            ]
        }))
        .unwrap();
    ui.app.replace(doc, &ui.ctx);
    ui.idle(ROOT);
    ui.click(ROOT, "Pop out");
    let id = mixer_id();
    ui.idle(id);
    let width = |ui: &DesktopWindows| ui.root.viewport_output[&id].builder.inner_size.unwrap().x;
    let expanded = width(&ui);
    ui.click(id, "Collapse Kit");
    ui.idle(ROOT);
    control(&ui.root, "Expand Kit in Arrangement");
    ui.inspect(id, |out| {
        control(out, "Group · Kit +3");
        control(out, "Mixer · Room");
    });
    let collapsed = width(&ui);
    assert!(expanded > collapsed, "{expanded} vs {collapsed}");
    ui.click(ROOT, "Expand Kit in Arrangement");
    ui.idle(id);
    assert_eq!(width(&ui), expanded);
    ui.click(id, "Compact");
    ui.idle(id);
    assert!(width(&ui) < expanded);
    ui.click(id, "Mixer · Two");
    assert_eq!(
        ui.app.workspace.as_ref().unwrap().selected_track(),
        ui.app.workspace.as_ref().unwrap().session.track_id(2)
    );
    ui.control(id, "Dock mixer", AccessAction::Click, None);
    ui.idle(ROOT);
    assert_eq!(
        control(&ui.root, "Compact").1.toggled(),
        Some(Toggled::True)
    );
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}
