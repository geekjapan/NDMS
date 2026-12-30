// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use eframe::egui::{
    self, CentralPanel, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    accesskit::{Action as Act, Node, Role},
    epaint::{ClippedShape, Primitive},
};
use ndms_project::ProjectDocument;
use ndms_session::{AutomationTarget, Command, DeviceId, DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use crate::{
    Action, Desktop, Workspace,
    control_automation::{Request, take},
    devices_editor::{
        DeviceEditor, device_name, effect_panel::tests::key, parameters::capture_cv_control,
        registered_slug, tests as editor,
    },
    theme,
};

mod patch;
mod wheel;

const PHYSICAL: i32 = 2;
const AURORA: i32 = 5;
const BASS: i32 = 7;

fn button(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]
}

struct Rig {
    ctx: Context,
    app: Desktop,
    panel: DeviceEditor,
    kind: i32,
    width: f32,
    hovered: Option<usize>,
    paint: Vec<ClippedShape>,
}

impl Rig {
    fn new(kind: i32, width: f32) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Part", "instrument": {"kind": kind}}]
            }))
            .unwrap();
        Self::open(document, kind, width)
    }

    fn open(document: ProjectDocument, kind: i32, width: f32) -> Self {
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        ctx.options_mut(|options| options.input_options.max_double_click_delay = 0.);
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let mut rig = Self {
            ctx,
            app,
            panel: DeviceEditor::default(),
            kind,
            width,
            hovered: None,
            paint: vec![],
        };
        rig.click(&device_name(
            registered_slug(DeviceKind::Instrument, kind).unwrap(),
        ));
        rig
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn device(&self) -> (TrackId, DeviceId) {
        let track = self.session().track_id(0).unwrap();
        let device = self.session().device_id(track, DeviceKind::Instrument, 0);
        (track, device.unwrap())
    }

    fn index(&self, id: &str) -> usize {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == self.kind)
            .unwrap();
        let position = registration.parameters.iter().position(|p| p.id == id);
        position.unwrap_or_else(|| panic!("no parameter {id}"))
    }

    fn values(&self) -> Vec<f32> {
        let document = self.session().document();
        ndms_instruments::read_parameter_values(
            document,
            &document.manifest()["tracks"][0]["instrument"],
        )
        .unwrap()
    }

    fn value(&self, id: &str) -> f32 {
        self.values()[self.index(id)]
    }

    fn set(&mut self, id: &str, value: f64) {
        let (_, device) = self.device();
        let index = self.index(id);
        self.edit(vec![Command::SetDeviceParameter {
            device,
            index,
            value,
        }]);
    }

    fn edit(&mut self, commands: Vec<Command>) {
        if !commands.is_empty() {
            let stamp = self.session().stamp();
            self.app
                .dispatch(Action::PanelCommands(stamp, commands), &self.ctx);
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<Node>, Vec<Command>) {
        self.frame_then(events, |_, _| {})
    }

    /// `after` runs inside the frame, where the app hands momentary controls to the engine.
    fn frame_then(
        &mut self,
        events: Vec<Event>,
        mut after: impl FnMut(&Context, &ProjectSession),
    ) -> (Vec<Node>, Vec<Command>) {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0);
        self.panel.refresh(session, track);
        let mut commands = Vec::new();
        let mut hovered = None;
        let (panel, width) = (&mut self.panel, self.width);
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 2400.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                commands.clear();
                CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    hovered = capture_cv_control(ui, |ui| {
                        panel.show(ui, session, track, &mut commands);
                    });
                    assert!(
                        ui.min_rect().right() <= right + 1.0,
                        "{} exceeds {right} at width {width}",
                        ui.min_rect().right()
                    );
                });
                after(ctx, session);
            },
        );
        self.hovered = hovered.map(|(index, _)| index);
        self.paint = output.shapes;
        let tree = output.platform_output.accesskit_update.unwrap();
        (
            tree.nodes.into_iter().map(|(_, node)| node).collect(),
            commands,
        )
    }

    fn node(&mut self, label: &str) -> Node {
        let (nodes, edits) = self.frame(vec![]);
        assert!(edits.is_empty());
        // A caption may repeat a tab's name, so prefer the control.
        nodes
            .iter()
            .filter(|node| {
                node.bounds().is_some()
                    && node.label().or(node.value()).map(str::trim_end) == Some(label)
            })
            .max_by_key(|node| !matches!(node.role(), Role::Label | Role::TextRun))
            .unwrap_or_else(|| {
                let labels: Vec<_> = nodes.iter().filter_map(|node| node.label()).collect();
                panic!("missing {label:?} in {labels:?}")
            })
            .clone()
    }

    fn at(&mut self, label: &str) -> Pos2 {
        center(&self.node(label))
    }

    /// The parameters whose menu opens somewhere on the page.
    fn offered(&mut self) -> BTreeSet<usize> {
        let (nodes, _) = self.frame(vec![]);
        let controls = nodes.iter().filter(|node| {
            node.bounds().is_some()
                && (node.supports_action(Act::Click)
                    || matches!(node.role(), Role::SpinButton | Role::Slider))
        });
        controls
            .filter_map(|node| {
                self.frame(vec![Event::PointerMoved(center(node))]);
                self.hovered
            })
            .collect()
    }

    fn press(&mut self, at: Pos2, button: PointerButton) -> Vec<Command> {
        let event = |pressed| Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(at), event(true), event(false)])
            .1
    }

    fn click(&mut self, label: &str) {
        let at = self.at(label);
        let commands = self.press(at, PointerButton::Primary);
        self.edit(commands);
    }

    fn enter(&mut self, label: &str, text: &str) {
        let at = self.at(label);
        assert!(self.press(at, PointerButton::Primary).is_empty());
        self.frame(vec![]);
        assert!(self.ctx.wants_keyboard_input(), "{label} takes no typing");
        self.frame(vec![Event::Text(text.into())]);
        let commands = self.frame(key(Key::Enter, Modifiers::NONE)).1;
        assert_eq!(commands.len(), 1, "{label} <- {text}: {commands:?}");
        self.edit(commands);
    }

    fn shown(&mut self, label: &str) -> String {
        let node = self.node(label);
        node.value().unwrap_or_default().to_owned()
    }

    /// Play each frame at its beat with automation recording on.
    fn record(&mut self, frames: impl IntoIterator<Item = (f64, Vec<Event>)>) {
        if !self.app.tempo_recording.write_armed() {
            self.app
                .dispatch(Action::ToggleTempoRecording, &self.ctx.clone());
        }
        self.app.playback.playing = true;
        for (beat, events) in frames {
            self.app.playback.beat = beat;
            self.app.publish_graph_recording(&self.ctx);
            let commands = self.frame(events).1;
            self.app.record_parameter_drags(&self.ctx);
            self.edit(commands);
            self.app.finish_parameter_pointer(&self.ctx);
        }
        self.app.playback.playing = false;
    }

    /// The beats and values that the instrument's lane for `id` holds, in playing order.
    fn points(&self, id: &str) -> Vec<(f64, f64)> {
        let manifest = self.session().document().manifest();
        let lanes = manifest["tracks"][0]["automation"].as_array();
        let name = ndms_instruments::named_automation_parameter(self.kind, self.index(id));
        let lane = lanes
            .into_iter()
            .flatten()
            .find(|lane| lane["pluginParamId"] == name.unwrap());
        lane.unwrap_or_else(|| panic!("no lane for {id}: {lanes:?}"))["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| {
                let number = |key: &str| point[key].as_f64().unwrap();
                (number("beat"), number("value"))
            })
            .collect()
    }

    fn lane(&self, id: &str) -> Vec<f64> {
        self.points(id).into_iter().map(|point| point.1).collect()
    }

    fn undo(&mut self) {
        let session = &mut self.app.workspace.as_mut().unwrap().session;
        session.undo(session.stamp()).unwrap();
    }

    fn values_after_reopening(&self) -> Vec<f32> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().canonicalize().unwrap().join("Card.nota");
        ndms_storage::save_as(self.session().document(), &path).unwrap();
        Self::open(ProjectDocument::open(&path).unwrap(), self.kind, self.width).values()
    }
}

fn center(node: &Node) -> Pos2 {
    let bounds = node.bounds().unwrap();
    egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.) as f32,
        ((bounds.y0 + bounds.y1) / 2.) as f32,
    )
}

/// Every page of the card, as the labels to click from the page before it.
fn pages(kind: i32) -> &'static [&'static [&'static str]] {
    match kind {
        PHYSICAL => &[&[], &["Resonator"], &["Resonator 2"]],
        AURORA => &[
            &["Global"],
            &["Filter"],
            &["Env"],
            &["LFO"],
            &["Mod", "1–3"],
            &["4–6"],
            &["7–8"],
            &["FX"],
        ],
        _ => &[&[], &["Mod"]],
    }
}

#[test]
fn every_sound_control_offers_automation_and_cv_on_its_card() {
    for kind in [PHYSICAL, AURORA, BASS] {
        for width in [260.0, 720.0] {
            let mut rig = Rig::new(kind, width);
            let mut offered = BTreeSet::new();
            for clicks in pages(kind) {
                for label in *clicks {
                    rig.click(label);
                }
                offered.extend(rig.offered());
                if kind == AURORA && clicks.contains(&"Mod") {
                    // The routing matrix scrolls sideways in a narrow dock.
                    let at = rig.at("Env 1 → Pitch");
                    for _ in 0..4 {
                        let mut events = vec![Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(-90., 0.),
                            modifiers: Modifiers::NONE,
                        }];
                        rig.frame(vec![Event::PointerMoved(at)]);
                        for _ in 0..30 {
                            rig.frame(std::mem::take(&mut events));
                        }
                        offered.extend(rig.offered());
                    }
                }
            }
            let missing: Vec<_> = (0..rig.values().len())
                .filter(|index| !offered.contains(index))
                .map(|index| ndms_instruments::parameter_name(kind, index).unwrap())
                .collect();
            assert!(missing.is_empty(), "kind {kind} at {width}: {missing:?}");
        }
    }
}

#[test]
fn choices_switches_and_routes_open_their_automation_lane() {
    for (kind, page, controls) in [
        (
            PHYSICAL,
            "Exciter",
            &[
                ("HP", "noisetype"),
                ("Mono", "mono"),
                ("Exp", "noiseenvexp"),
            ][..],
        ),
        (
            AURORA,
            "Mod",
            &[("Env 1 → Pitch", "mtx0_0"), ("Random → Pan", "mtx7_6")],
        ),
        (
            BASS,
            "Signal",
            &[
                ("Notch", "filtype"),
                ("24 dB", "filslope"),
                ("Legato", "legato"),
            ],
        ),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        rig.click(page);
        for &(label, id) in controls {
            let at = rig.at(label);
            take(&rig.ctx);
            assert!(rig.press(at, PointerButton::Secondary).is_empty());
            rig.click("Show automation");
            let ((track, device), index) = (rig.device(), rig.index(id));
            assert!(
                matches!(
                    take(&rig.ctx),
                    Some((_, Request::Show(Some(shown), AutomationTarget::Device { device: d, param })))
                        if shown == track && d == device && param == index
                ),
                "{label}"
            );
        }
    }
}

/// ValueEntry.cs 105-113 and 332-361: the menu types over the whole value.
#[test]
fn f2014_instrument_value_menus_offer_typing() {
    const FLUX: i32 = 11;
    for (kind, label, id, typed, stored) in [
        (AURORA, "Osc1 Detune", "osc1detune", "-10 c", 0.4),
        (FLUX, "Space", "space", "0.25", 0.25),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        rig.set(id, 0.75);
        let at = rig.at(label);
        assert!(rig.press(at, PointerButton::Secondary).is_empty());
        rig.click("Type value…");
        rig.frame(vec![]);
        assert!(rig.ctx.wants_keyboard_input(), "{label} takes no typing");
        rig.frame(vec![Event::Text(typed.into())]);
        let commands = rig.frame(key(Key::Enter, Modifiers::NONE)).1;
        assert_eq!(commands.len(), 1, "{label}: {commands:?}");
        rig.edit(commands);
        assert!((rig.value(id) - stored).abs() < 1e-6, "{label}");
        rig.undo();
        assert_eq!(rig.value(id), 0.75, "{label}");
    }
    // A switch has nothing to type.
    let mut rig = Rig::new(PHYSICAL, 720.0);
    rig.click("Exciter");
    let at = rig.at("Mono");
    rig.press(at, PointerButton::Secondary);
    let (nodes, _) = rig.frame(vec![]);
    let offers = |text| nodes.iter().any(|node| node.label() == Some(text));
    assert!(offers("Show automation") && !offers("Type value…"));
}

#[test]
fn cards_show_and_accept_the_engines_own_units() {
    // Label, parameter, stored value, what Nota prints for it, typed text and the value it stores.
    type Case = (
        &'static str,
        &'static str,
        f64,
        &'static str,
        &'static str,
        f64,
    );
    let cases: [(i32, &[&str], &[Case]); 9] = [
        (
            AURORA,
            &[],
            &[
                ("Osc1 Octave", "osc1oct", 2. / 3., "+1", "-2", 1. / 6.),
                ("Osc1 Detune", "osc1detune", 0.75, "+25 c", "-10 c", 0.4),
                ("Sub Octave", "suboct", 0.25, "−2", "0", 0.75),
                ("Unison", "unison", 0.5, "4", "7", 1.),
                ("Unison Detune", "unidetune", 0.5, "25 c", "40", 0.8),
                ("Osc1 Position", "position", 0.4, "7/16", "16/16", 1.),
            ],
        ),
        (
            AURORA,
            &["Filter"],
            &[
                ("Cutoff", "cutoff", 0.5, "600 Hz", "1.8 kHz", 0.661_505),
                ("Filter 2 Freq", "fil2freq", 1., "18 kHz", "20 Hz", 0.),
                ("Filter 1 Env", "fil1env", 0.75, "+50%", "-20%", 0.4),
            ],
        ),
        (
            AURORA,
            &["Env"],
            &[
                ("Attack", "attack", 1., "2.00 s", "1 ms", 0.),
                ("Env2 Decay", "env2decay", 0.5, "77 ms", "3 s", 1.),
                ("Release", "release", 0., "2 ms", "4 s", 1.),
            ],
        ),
        (
            AURORA,
            &["LFO"],
            &[
                ("LFO1 Rate", "lfo1rate", 0.5, "1.0 Hz", "20 Hz", 1.),
                ("LFO2 Rate", "lfo2rate", 0., "0.05 Hz", "1 Hz", 0.5),
            ],
        ),
        (
            BASS,
            &[],
            &[
                ("Pulse Width", "oscpw", 0.5, "50%", "95%", 1.),
                ("Osc Octave", "oscoctave", 0.25, "−1 oct", "2 oct", 1.),
                ("Osc Semi", "oscsemi", 0.5, "0 st", "-7", 0.208_333),
                ("Filter Freq", "filfreq", 0., "30 Hz", "18 kHz", 1.),
                ("Filter Env", "filenv", 0.25, "−50%", "+100%", 1.),
                ("Glide", "glide", 0., "off", "600 ms", 1.),
                ("Unison", "unison", 0., "off", "40%", 0.4),
                ("Out Pan", "outpan", 0.25, "L50", "R30", 0.65),
            ],
        ),
        (
            BASS,
            &["Mod"],
            &[
                ("LFO Rate", "lforate", 1., "30 Hz", "0.05 Hz", 0.),
                ("LFO →Pitch", "lfopitch", 0.75, "+6.0 st", "-3", 0.375),
                ("Filter Decay", "fdecay", 1., "4.00 s", "2 ms", 0.),
                ("Release", "release", 1., "5.00 s", "2 ms", 0.),
            ],
        ),
        (
            PHYSICAL,
            &[],
            &[
                ("Mallet Stiffness", "malletstiff", 0.45, "45%", "10", 0.1),
                ("Noise Env", "noiseenv", 0.75, "+50%", "-100%", 0.),
                ("Noise Freq", "noisefreq", 1., "12 kHz", "60 Hz", 0.),
                ("Noise Attack", "noisea", 1., "2.00 s", "1 ms", 0.),
                ("Tune", "tune", 0.75, "+12 st", "-24 st", 0.),
                ("Fine", "fine", 0.25, "−50 c", "100 c", 1.),
                ("Note Off", "noteoff", 0.3, "30%", "70%", 0.7),
                ("Pan", "pan", 1., "R100", "C", 0.5),
            ],
        ),
        (
            PHYSICAL,
            &["Resonator"],
            &[
                ("Res1 Decay", "r1decay", 0., "40 ms", "18 s", 1.),
                ("Res1 Ratio", "r1ratio", 0.5, "1.00", "1.25", 0.75),
                ("Res1 Tune", "r1tune", 0.6, "+4.8 st", "-12 st", 0.25),
                ("Res Mix", "resmix", 0.75, "50 / 100", "100 / 40", 0.2),
            ],
        ),
        (
            PHYSICAL,
            &["Resonator", "Resonator 2"],
            &[("Res2 Tune", "r2tune", 0.5, "0 st", "24", 1.)],
        ),
    ];
    for (kind, clicks, cases) in cases {
        let mut rig = Rig::new(kind, 720.0);
        for label in clicks {
            rig.click(label);
        }
        for &(label, id, stored, shown, typed, expected) in cases {
            rig.set(id, stored);
            assert_eq!(rig.shown(label), shown, "{label}");
            let before = rig.values();
            rig.enter(label, typed);
            let mut after = before.clone();
            after[rig.index(id)] = expected as f32;
            assert!(
                (rig.value(id) - expected as f32).abs() < 1e-5,
                "{label} <- {typed}: {}",
                rig.value(id)
            );
            after[rig.index(id)] = rig.value(id);
            assert_eq!(rig.values(), after, "{label} changed another parameter");
            rig.undo();
            assert_eq!(rig.values(), before, "{label}");
        }
    }
}

#[test]
fn bass_and_physical_buttons_write_the_corners_nota_writes() {
    for (kind, cases) in [
        (
            BASS,
            &[
                ("Osc square", "oscshape", 1.),
                ("Osc saw", "oscshape", 2. / 3.),
                ("Osc triangle", "oscshape", 1. / 3.),
                ("Osc sine", "oscshape", 0.),
                ("Sub triangle", "subwave", 1.),
                ("Sub square", "subwave", 0.5),
                ("Sub octave −2", "suboctave", 1.),
                ("BP", "filtype", 2. / 3.),
                ("12 dB", "filslope", 0.),
                ("Poly", "mono", 0.),
                ("Legato", "legato", 1.),
                ("±12", "bendrange", 1.),
            ][..],
        ),
        (
            PHYSICAL,
            &[
                ("BP", "noisetype", 0.5),
                ("Exp", "noiseenvexp", 1.),
                ("Mono", "mono", 1.),
            ],
        ),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        for &(label, id, expected) in cases {
            rig.click(label);
            assert!(
                (f64::from(rig.value(id)) - expected).abs() < 1e-6,
                "{label}"
            );
        }
        let edited = rig.values();
        assert_eq!(rig.values_after_reopening(), edited);
    }
}

#[test]
fn chips_and_fields_write_automation_while_the_song_records() {
    for (kind, clicks, chip, chip_id, field, field_id) in [
        (
            PHYSICAL,
            &[][..],
            "HP",
            "noisetype",
            "Noise Freq",
            "noisefreq",
        ),
        (AURORA, &["Mod"], "Mono", "mono", "LFO 1 → Cutoff", "mtx2_3"),
        (BASS, &[], "Osc square", "oscshape", "Pulse Width", "oscpw"),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        for label in clicks {
            rig.click(label);
        }
        if kind == AURORA {
            rig.click("Global");
        }
        let before = rig.session().document().manifest().clone();
        rig.app
            .dispatch(Action::ToggleTempoRecording, &rig.ctx.clone());
        rig.app.playback.playing = true;
        rig.app.playback.beat = 1.0;
        rig.app.publish_graph_recording(&rig.ctx);
        rig.click(chip);
        rig.app.finish_parameter_pointer(&rig.ctx);
        let start = rig.at(field);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for (beat, events) in [
            (2.0, vec![Event::PointerMoved(start), button(start, true)]),
            (2.25, vec![Event::PointerMoved(start - egui::vec2(0., 30.))]),
            (2.5, vec![Event::PointerMoved(start - egui::vec2(0., 60.))]),
            (2.75, vec![button(start - egui::vec2(0., 60.), false)]),
        ] {
            rig.app.playback.beat = beat;
            rig.app.publish_graph_recording(&rig.ctx);
            let commands = rig.frame(events).1;
            rig.app.record_parameter_drags(&rig.ctx);
            rig.edit(commands);
            rig.app.finish_parameter_pointer(&rig.ctx);
        }
        let manifest = rig.session().document().manifest().clone();
        let lanes = manifest["tracks"][0]["automation"].as_array().unwrap();
        for id in [chip_id, field_id] {
            let lane = lanes.iter().find(|lane| lane["pluginParamId"] == id);
            let lane = lane.unwrap_or_else(|| panic!("{id} was not recorded: {lanes:?}"));
            assert!(!lane["points"].as_array().unwrap().is_empty(), "{id}");
        }
        rig.undo();
        rig.undo();
        assert_eq!(rig.session().document().manifest(), &before);
    }
}

#[test]
fn aurora_pitch_wheel_bends_while_held_and_springs_back() {
    use crate::devices_editor::volt::wheel::VoltBendPreview;
    use ndms_realtime::GraphStamp;

    for (stored, resting) in [(0.5, "±2 st"), (0.625, "+0.5 st")] {
        let mut rig = Rig::new(AURORA, 720.0);
        rig.set("bend", stored);
        let stamp = rig.session().stamp();
        let graph = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let renderer = ndms_engine::Renderer::prepare(rig.session().document(), 44_100).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
        control.play();
        let mut preview = VoltBendPreview::default();
        assert_eq!(rig.shown("Pitch bend"), resting);
        let wheel = rig.node("Pitch bend").bounds().unwrap();
        let near_top = egui::pos2(
            ((wheel.x0 + wheel.x1) / 2.) as f32,
            (wheel.y0 + (wheel.y1 - wheel.y0) * 0.3) as f32,
        );
        let before = rig.session().document().manifest().clone();
        let mut frame = |rig: &mut Rig, pressed| {
            let events = vec![
                Event::PointerMoved(near_top),
                Event::PointerButton {
                    pos: near_top,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ];
            let (nodes, edits) = rig.frame_then(events, |ctx, session| {
                preview.update(ctx, Some(&mut control), Some(session), true);
            });
            assert!(edits.is_empty(), "the wheel changed the patch: {edits:?}");
            audio.process(&mut [[0.0; 2]; 128]);
            let node = nodes.iter().find(|node| node.label() == Some("Pitch bend"));
            (
                node.unwrap().value().unwrap().to_owned(),
                control.delivered_controller(0, 128).unwrap(),
            )
        };
        let (text, added) = frame(&mut rig, true);
        // Aurora adds MIDI bend to its stored bend, and the wheel reads the sum.
        let heard = 2.0 * (f64::from(added) + (stored - 0.5) * 2.0);
        let shown: f64 = text.strip_suffix(" st").unwrap().parse().unwrap();
        assert!(shown > 0.5 && shown < 1.9, "{text}");
        assert!((shown - heard).abs() < 0.051, "{text} sounds as {heard}");
        assert_eq!(frame(&mut rig, false), (resting.to_owned(), 0.0));
        assert_eq!(rig.session().document().manifest(), &before);
    }
}

#[test]
fn the_three_cards_paint_no_stock_colour_on_a_light_palette() {
    let stock = [
        ("WELL", theme::WELL),
        ("LINE", theme::LINE),
        ("GRID", theme::GRID),
        ("INK", theme::INK),
        ("MUTED", theme::MUTED),
        ("SUBTLE", theme::SUBTLE),
        ("SELECTED", theme::SELECTED),
        ("AMBER", theme::AMBER),
    ];
    let mut found = BTreeSet::new();
    for kind in [PHYSICAL, AURORA, BASS] {
        let mut rig = Rig::new(kind, 900.0);
        theme::apply_appearance(
            &rig.ctx,
            false,
            theme::Appearance {
                color_mode: theme::ColorMode::Light,
                ..Default::default()
            },
        );
        for clicks in pages(kind) {
            for label in *clicks {
                rig.click(label);
            }
            rig.frame(vec![]);
            let shapes = std::mem::take(&mut rig.paint);
            for clipped in rig.ctx.tessellate(shapes, 1.0) {
                let Primitive::Mesh(mesh) = clipped.primitive else {
                    continue;
                };
                for (name, color) in stock {
                    if mesh.vertices.iter().any(|vertex| vertex.color == color) {
                        found.insert((kind, *clicks, name));
                    }
                }
            }
        }
    }
    assert_eq!(found, BTreeSet::new());
}

#[test]
fn aurora_matrix_values_line_up_with_their_sources() {
    let mut rig = Rig::new(AURORA, 900.0);
    rig.click("Mod");
    let nodes = rig.frame(vec![]).0;
    let bounds = |name: &str| {
        let named = |node: &&Node| node.label().or(node.value()) == Some(name);
        nodes.iter().find(named).unwrap().bounds().unwrap()
    };
    let mut above = f64::MIN;
    for (source, label) in ["Env 1", "Env 2", "LFO 1", "LFO 2"].into_iter().enumerate() {
        let value = rig.index(&format!("mtx{source}_0"));
        let value = ndms_instruments::parameter_name(AURORA, value).unwrap();
        let (label, value) = (bounds(label), bounds(value));
        let apart = (label.y0 + label.y1 - value.y0 - value.y1) / 2.0;
        assert!(apart.abs() < 2.0, "row {source} is {apart} points off");
        assert!(value.y0 >= above, "row {source} covers the row above");
        above = value.y1;
    }
}

#[test]
fn aurora_draws_only_sounding_waves_in_ink() {
    // Whether each plot on the page holds an ink line, from top left to bottom right.
    // AuroraTableView.cs:35-46
    fn inked(rig: &mut Rig) -> Vec<bool> {
        rig.frame(vec![]);
        let shapes: Vec<_> = rig.paint.iter().map(|clipped| &clipped.shape).collect();
        let plots = shapes.iter().filter_map(|shape| match shape {
            egui::Shape::Rect(rect) if rect.fill == theme::WELL => Some(rect.rect),
            _ => None,
        });
        plots
            .filter(|plot| plot.height() > 50.0)
            .map(|plot| {
                shapes.iter().any(|shape| match shape {
                    egui::Shape::Path(path) => {
                        path.stroke.color == egui::epaint::ColorMode::Solid(theme::role("VizInk"))
                            && plot
                                .expand(path.stroke.width)
                                .contains_rect(shape.visual_bounding_rect())
                    }
                    _ => false,
                })
            })
            .collect()
    }
    let mut rig = Rig::new(AURORA, 900.0);
    assert_eq!(inked(&mut rig), [true, false]);
    rig.set("osc2on", 1.0);
    assert_eq!(inked(&mut rig), [true, true]);
    rig.click("LFO");
    assert_eq!(inked(&mut rig), [true, true]);
}
